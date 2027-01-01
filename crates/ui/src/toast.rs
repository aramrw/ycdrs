use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Duration;

use gpui_kit::{
    Anchor, App, Window,
    component::{WindowExt as _, notification::Notification},
};

struct AppToastId;

static NEXT_TOAST_ID: AtomicU64 = AtomicU64::new(1);

/// Default auto-dismiss duration for toast notifications.
pub const TOAST_DURATION: Duration = Duration::from_millis(2200);

/// Pushes a bottom-right toast notification that auto-dismisses after [`TOAST_DURATION`].
pub fn push_toast(window: &mut Window, cx: &mut App, note: Notification) {
    let id = NEXT_TOAST_ID.fetch_add(1, Ordering::Relaxed);
    let note = note.id1::<AppToastId>(id).placement(Anchor::BottomRight);
    window.push_notification(note, cx);

    window
        .spawn(cx, async move |cx| {
            cx.background_executor().timer(TOAST_DURATION).await;
            let _ = cx.update(|window, cx| {
                window.remove_notification1::<AppToastId>(id, cx);
            });
        })
        .detach();
}
