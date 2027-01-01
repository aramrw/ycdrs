use std::cell::RefCell;
use std::rc::Rc;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};

use gpui_kit::{
    AnyWindowHandle, App, AppContext as _, Bounds, Entity, Pixels, Point, Size,
    WindowBackgroundAppearance, WindowBounds, WindowId, WindowKind, WindowOptions, px,
};
use yomichan_ipc::{
    PopupAnchor, SelectedEntrySnapshot, compute_popup_origin, compute_popup_origin_below,
};

use crate::drafts::PendingNotesDb;
use crate::service::{LookupOutcome, SharedYomichan};
use crate::ui_config::SharedUiSettings;

use super::{DEFAULT_POPUP_HEIGHT, DEFAULT_POPUP_WIDTH, DictionaryPopupView, PopupCallbacks};

/// Computes GPUI window bounds for a floating popup of `(popup_w, popup_h)` anchored to
/// `anchor` on the matching display (falling back to the primary display).
pub fn popup_bounds_for_anchor(
    anchor: Option<PopupAnchor>,
    popup_w: f32,
    popup_h: f32,
    cx: &App,
) -> Bounds<Pixels> {
    popup_bounds_for_anchor_with_preference(anchor, popup_w, popup_h, false, cx)
}

/// Same as [`popup_bounds_for_anchor`], except it prefers placing the popup directly below
/// `anchor.bottom_y` (ideal for dropdown popups opened from a top header toolbar).
pub fn popup_bounds_for_anchor_below(
    anchor: Option<PopupAnchor>,
    popup_w: f32,
    popup_h: f32,
    cx: &App,
) -> Bounds<Pixels> {
    popup_bounds_for_anchor_with_preference(anchor, popup_w, popup_h, true, cx)
}

fn popup_bounds_for_anchor_with_preference(
    anchor: Option<PopupAnchor>,
    popup_w: f32,
    popup_h: f32,
    prefer_below: bool,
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
                a.x >= dx && a.x <= dx + dw && a.top_y >= dy && a.top_y <= dy + dh
            })
        })
        .or_else(|| cx.primary_display());

    match display {
        Some(display) => {
            let b = display.bounds();
            let (x, y) = if prefer_below {
                compute_popup_origin_below(
                    anchor,
                    popup_w,
                    popup_h,
                    f32::from(b.origin.x),
                    f32::from(b.origin.y),
                    f32::from(b.size.width),
                    f32::from(b.size.height),
                )
            } else {
                compute_popup_origin(
                    anchor,
                    popup_w,
                    popup_h,
                    f32::from(b.origin.x),
                    f32::from(b.origin.y),
                    f32::from(b.size.width),
                    f32::from(b.size.height),
                )
            };
            Bounds {
                origin: Point::new(px(x), px(y)),
                size: Size::new(px(popup_w), px(popup_h)),
            }
        }
        None => Bounds::centered(None, gpui_kit::size(px(popup_w), px(popup_h)), cx),
    }
}

#[derive(Clone)]
struct SuspendedPopup {
    ycd: SharedYomichan,
    drafts: PendingNotesDb,
    ui_settings: SharedUiSettings,
    callbacks: PopupCallbacks,
    outcome: LookupOutcome,
    sentence: Option<String>,
    pinned: bool,
    bounds: WindowBounds,
    nesting_depth: usize,
    active_count: Arc<AtomicUsize>,
}

/// Shared handle managing the lifecycle and positioning of a single floating
/// [`DictionaryPopupView`] window.
#[derive(Clone, Default)]
pub struct PopupController {
    slot: Rc<RefCell<Option<(AnyWindowHandle, Entity<DictionaryPopupView>)>>>,
    suspended: Rc<RefCell<Option<SuspendedPopup>>>,
    active_flag: Arc<AtomicBool>,
    active_count: Arc<AtomicUsize>,
}

impl PopupController {
    pub fn new() -> Self {
        Self::default()
    }

    pub(super) fn new_child(active_flag: Arc<AtomicBool>, active_count: Arc<AtomicUsize>) -> Self {
        Self {
            slot: Rc::new(RefCell::new(None)),
            suspended: Rc::new(RefCell::new(None)),
            active_flag,
            active_count,
        }
    }

    pub fn is_open(&self) -> bool {
        self.slot.borrow().is_some()
    }

    pub fn active_flag(&self) -> Arc<AtomicBool> {
        self.active_flag.clone()
    }

    pub fn on_window_closed(&self, closed_id: WindowId) {
        if let Ok(mut guard) = self.slot.try_borrow_mut() {
            if guard.as_ref().is_some_and(|(h, _)| h.window_id() == closed_id) {
                *guard = None;
                if self.active_count.load(Ordering::Relaxed) == 0 {
                    self.active_flag.store(false, Ordering::Relaxed);
                }
            }
        }
    }

    #[allow(clippy::too_many_arguments)]
    pub fn show_or_update(
        &self,
        ycd: &SharedYomichan,
        drafts: &PendingNotesDb,
        ui_settings: &SharedUiSettings,
        callbacks: &PopupCallbacks,
        outcome: LookupOutcome,
        sentence: Option<String>,
        anchor: Option<PopupAnchor>,
        cx: &mut App,
    ) {
        self.show_or_update_inner(
            ycd,
            drafts,
            ui_settings,
            callbacks,
            outcome,
            sentence,
            anchor,
            false,
            0,
            cx,
        );
    }

    /// Same as [`Self::show_or_update`], preferring placement directly below `anchor.bottom_y`
    /// and tracking `nesting_depth` for recursive Yomitan-style hover popups.
    #[allow(clippy::too_many_arguments)]
    pub fn show_or_update_below(
        &self,
        ycd: &SharedYomichan,
        drafts: &PendingNotesDb,
        ui_settings: &SharedUiSettings,
        callbacks: &PopupCallbacks,
        outcome: LookupOutcome,
        sentence: Option<String>,
        anchor: Option<PopupAnchor>,
        nesting_depth: usize,
        cx: &mut App,
    ) {
        self.show_or_update_inner(
            ycd,
            drafts,
            ui_settings,
            callbacks,
            outcome,
            sentence,
            anchor,
            true,
            nesting_depth,
            cx,
        );
    }

    #[allow(clippy::too_many_arguments)]
    fn show_or_update_inner(
        &self,
        ycd: &SharedYomichan,
        drafts: &PendingNotesDb,
        ui_settings: &SharedUiSettings,
        callbacks: &PopupCallbacks,
        outcome: LookupOutcome,
        sentence: Option<String>,
        anchor: Option<PopupAnchor>,
        prefer_below: bool,
        nesting_depth: usize,
        cx: &mut App,
    ) {
        *self.suspended.borrow_mut() = None;
        let bounds = popup_bounds_for_anchor_with_preference(
            anchor,
            DEFAULT_POPUP_WIDTH,
            DEFAULT_POPUP_HEIGHT,
            prefer_below,
            cx,
        );
        let existing = self.slot.borrow().clone();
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
                    view.update(cx, |v, cx| {
                        v.set_nesting_depth(nesting_depth, cx);
                        v.set_result(o, s, cx);
                    });
                    window.refresh();
                }
            });
            if updated.is_ok() && !needs_reposition {
                return;
            }
            let prev = self.slot.borrow_mut().take();
            if let Some((prev_handle, prev_view)) = prev {
                let _ = prev_handle.update(cx, |_, window, cx| {
                    prev_view.update(cx, |v, cx| v.hide_children(cx));
                    window.remove_window();
                });
            }
        }

        self.open_window_at(
            ycd,
            drafts,
            ui_settings,
            callbacks,
            outcome,
            sentence,
            false,
            nesting_depth,
            WindowBounds::Windowed(bounds),
            cx,
        );
    }

    #[allow(clippy::too_many_arguments)]
    fn open_window_at(
        &self,
        ycd: &SharedYomichan,
        drafts: &PendingNotesDb,
        ui_settings: &SharedUiSettings,
        callbacks: &PopupCallbacks,
        outcome: LookupOutcome,
        sentence: Option<String>,
        pinned: bool,
        nesting_depth: usize,
        window_bounds: WindowBounds,
        cx: &mut App,
    ) {
        let opts = WindowOptions {
            kind: WindowKind::PopUp,
            focus: false,
            show: true,
            window_background: WindowBackgroundAppearance::Opaque,
            titlebar: None,
            is_movable: true,
            is_resizable: true,
            window_bounds: Some(window_bounds),
            ..Default::default()
        };

        let ycd_p = ycd.clone();
        let drafts_p = drafts.clone();
        let ui_p = ui_settings.clone();
        let callbacks_p = callbacks.clone();
        let flag = self.active_flag.clone();
        let count = self.active_count.clone();
        if let Ok((handle, view)) = gpui_kit::open_window(opts, cx, move |window, cx| {
            cx.new(|cx| {
                let mut v =
                    DictionaryPopupView::new(ycd_p, drafts_p, ui_p, callbacks_p, window, cx);
                v.set_active_tracking(flag, count);
                v.set_nesting_depth(nesting_depth, cx);
                v.set_result(outcome, sentence, cx);
                v.set_pinned(pinned, cx);
                v
            })
        }) {
            *self.slot.borrow_mut() = Some((handle, view));
        }
    }

    pub fn hide(&self, force: bool, cx: &mut App) {
        if !force {
            let is_pinned = self
                .slot
                .borrow()
                .as_ref()
                .is_some_and(|(_, view)| view.read(cx).is_pinned());
            if is_pinned {
                return;
            }
        }
        *self.suspended.borrow_mut() = None;
        let popup = self.slot.borrow_mut().take();
        if let Some((handle, view)) = popup {
            let _ = handle.update(cx, |_, window, cx| {
                view.update(cx, |v, cx| v.hide_children(cx));
                window.remove_window();
            });
        }
        if self.active_count.load(Ordering::Relaxed) == 0 {
            self.active_flag.store(false, Ordering::Relaxed);
        }
    }

    /// Temporarily hides the floating popup while preserving its state and bounds,
    /// unless the user is currently interacting with it.
    pub fn suspend(&self, cx: &mut App) {
        if self.active_flag.load(Ordering::Relaxed) {
            return;
        }
        let existing = self.slot.borrow().clone();
        let Some((handle, view)) = existing else {
            return;
        };

        let mut should_suspend = false;
        let mut captured: Option<SuspendedPopup> = None;
        let _ = handle.update(cx, |_, window, cx| {
            if window.is_window_active() {
                self.active_flag.store(true, Ordering::Relaxed);
                return;
            }
            should_suspend = true;
            let bounds = window.window_bounds();
            let (captured_state, active_count) = {
                let view_ref = view.read(cx);
                let snap = view_ref.current_snapshot(cx).map(|(outcome, sentence, pinned)| {
                    (
                        view_ref.ycd.clone(),
                        view_ref.drafts.clone(),
                        view_ref.ui_settings.clone(),
                        view_ref.callbacks.clone(),
                        outcome,
                        sentence,
                        pinned,
                        view_ref.nesting_depth(),
                    )
                });
                (snap, view_ref.active_count_handle())
            };
            if let Some((ycd, drafts, ui_settings, callbacks, outcome, sentence, pinned, nesting_depth)) =
                captured_state
            {
                captured = Some(SuspendedPopup {
                    ycd,
                    drafts,
                    ui_settings,
                    callbacks,
                    outcome,
                    sentence,
                    pinned,
                    bounds,
                    nesting_depth,
                    active_count,
                });
            }
            view.update(cx, |v, cx| v.hide_children(cx));
            window.remove_window();
        });

        if should_suspend {
            self.slot.borrow_mut().take();
            if self.active_count.load(Ordering::Relaxed) == 0 {
                self.active_flag.store(false, Ordering::Relaxed);
            }
            *self.suspended.borrow_mut() = captured;
        }
    }

    /// Restores a previously suspended floating popup at its saved bounds and state.
    pub fn restore(&self, cx: &mut App) {
        let Some(saved) = self.suspended.borrow_mut().take() else {
            return;
        };
        if self.slot.borrow().is_some() {
            return;
        }
        let _ = saved.active_count;
        self.open_window_at(
            &saved.ycd,
            &saved.drafts,
            &saved.ui_settings,
            &saved.callbacks,
            saved.outcome,
            saved.sentence,
            saved.pinned,
            saved.nesting_depth,
            saved.bounds,
            cx,
        );
    }

    pub fn set_anki_status(&self, entry_idx: usize, status: String, cx: &mut App) {
        let existing = self.slot.borrow().clone();
        if let Some((handle, view)) = existing {
            let _ = handle.update(cx, |_, window, cx| {
                view.update(cx, |v, cx| v.set_anki_status(entry_idx, status, cx));
                window.refresh();
            });
        }
    }

    pub fn current_query(&self, cx: &App) -> Option<String> {
        self.slot
            .borrow()
            .as_ref()
            .and_then(|(_, view)| view.read(cx).current_query(cx))
    }

    pub fn selected_entry_snapshot(&self, cx: &App) -> Option<SelectedEntrySnapshot> {
        self.slot
            .borrow()
            .as_ref()
            .and_then(|(_, view)| view.read(cx).selected_entry_snapshot(cx))
    }
}
