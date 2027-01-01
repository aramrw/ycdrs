use gpui_kit::{ElementId, Modifiers};

use crate::scan_text::{ActiveScanHighlight, ScanHoverHit};
use crate::service::{LookupOutcome, SharedYomichan, lookup_at_byte_offset, snap_byte_offset_to_word_start};
use crate::ui_config::{HoverScanTrigger, SharedUiSettings};

/// Runtime configuration controlling when and how hover dictionary scanning fires.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct HoverScanConfig {
    pub enabled: bool,
    pub trigger: HoverScanTrigger,
    pub debounce_ms: u64,
}

impl Default for HoverScanConfig {
    fn default() -> Self {
        Self {
            enabled: true,
            trigger: HoverScanTrigger::Shift,
            debounce_ms: 30,
        }
    }
}

impl HoverScanConfig {
    pub fn from_settings(ui_settings: Option<&SharedUiSettings>) -> Self {
        match ui_settings {
            Some(s) => Self {
                enabled: s.hover_popups_enabled(),
                trigger: s.hover_scan_trigger(),
                debounce_ms: 30,
            },
            None => Self::default(),
        }
    }
}

/// Decision returned by [`HoverScanTracker`] after a pointer or modifier event.
#[derive(Clone, Debug)]
pub enum ScanAction {
    None,
    Lookup(ScanHoverHit),
}

/// Stateful per-level hover scan tracker supporting modifier-while-stationary triggering
/// (e.g. holding `Shift` while the cursor is already over a word) and deduplication.
#[derive(Clone, Debug, Default)]
pub struct HoverScanTracker {
    last_pointer_hit: Option<ScanHoverHit>,
    last_dispatched_key: Option<(ElementId, usize)>,
}

impl HoverScanTracker {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn on_hover_hit(&mut self, hit: Option<ScanHoverHit>, cfg: &HoverScanConfig) -> ScanAction {
        let Some(hit) = hit else {
            self.last_pointer_hit = None;
            self.last_dispatched_key = None;
            return ScanAction::None;
        };

        self.last_pointer_hit = Some(hit.clone());

        if !cfg.enabled || hit.mouse_button_down || !cfg.trigger.matches_modifiers(hit.modifiers) {
            return ScanAction::None;
        }

        let snapped = snap_byte_offset_to_word_start(hit.text.as_ref(), hit.byte_offset);
        let key = (hit.span_id.clone(), snapped);
        if self.last_dispatched_key.as_ref() == Some(&key) {
            return ScanAction::None;
        }
        self.last_dispatched_key = Some(key);
        ScanAction::Lookup(hit)
    }

    pub fn on_modifiers_changed(&mut self, mods: Modifiers, cfg: &HoverScanConfig) -> ScanAction {
        if !cfg.enabled || !cfg.trigger.matches_modifiers(mods) {
            self.last_dispatched_key = None;
            return ScanAction::None;
        }

        let Some(mut hit) = self.last_pointer_hit.clone() else {
            return ScanAction::None;
        };
        if hit.mouse_button_down {
            return ScanAction::None;
        }
        hit.modifiers = mods;
        self.last_pointer_hit = Some(hit.clone());

        let snapped = snap_byte_offset_to_word_start(hit.text.as_ref(), hit.byte_offset);
        let key = (hit.span_id.clone(), snapped);
        if self.last_dispatched_key.as_ref() == Some(&key) {
            return ScanAction::None;
        }
        self.last_dispatched_key = Some(key);
        ScanAction::Lookup(hit)
    }

    pub fn has_pointer_hit(&self) -> bool {
        self.last_pointer_hit.is_some()
    }

    pub fn reset_dispatched(&mut self) {
        self.last_dispatched_key = None;
    }

    pub fn clear(&mut self) {
        self.last_pointer_hit = None;
        self.last_dispatched_key = None;
    }
}

/// Performs a dictionary lookup at `hit.byte_offset` inside `hit.text` and returns the
/// matched highlight range, outcome, and sentence context when entries are found.
pub fn lookup_hover_hit(
    ycd: &SharedYomichan,
    hit: &ScanHoverHit,
) -> Option<(ActiveScanHighlight, LookupOutcome, String)> {
    let text = hit.text.as_ref();
    let Ok(Some((start_byte, outcome))) = lookup_at_byte_offset(ycd, text, hit.byte_offset) else {
        return None;
    };
    if outcome.entries.is_empty() || outcome.matched_byte_len == 0 {
        return None;
    }
    let end_byte = (start_byte + outcome.matched_byte_len).min(text.len());
    if start_byte >= end_byte {
        return None;
    }
    Some((
        ActiveScanHighlight {
            span_id: hit.span_id.clone(),
            range: start_byte..end_byte,
        },
        outcome,
        text.to_string(),
    ))
}

#[cfg(test)]
mod tests {
    use gpui_kit::{ElementId, Modifiers, SharedString};
    use yomichan_ipc::PopupAnchor;

    use super::{HoverScanConfig, HoverScanTracker, ScanAction};
    use crate::scan_text::ScanHoverHit;
    use crate::ui_config::HoverScanTrigger;

    fn make_hit(text: &str, byte_offset: usize, modifiers: Modifiers, button_down: bool) -> ScanHoverHit {
        let anchor = PopupAnchor {
            x: 100.0,
            top_y: 40.0,
            bottom_y: 60.0,
        };
        ScanHoverHit {
            span_id: ElementId::Name("span-1".into()),
            text: SharedString::from(text.to_string()),
            byte_offset,
            window_anchor: anchor,
            screen_anchor: anchor,
            modifiers,
            mouse_button_down: button_down,
        }
    }

    #[test]
    fn shift_trigger_supports_stationary_modifier_press_and_dedups() {
        let mut tracker = HoverScanTracker::new();
        let cfg = HoverScanConfig {
            enabled: true,
            trigger: HoverScanTrigger::Shift,
            debounce_ms: 0,
        };
        let shift = Modifiers {
            shift: true,
            ..Default::default()
        };

        // Plain hover records pointer position without triggering lookup.
        assert!(matches!(
            tracker.on_hover_hit(Some(make_hit("hola mundo", 1, Modifiers::default(), false)), &cfg),
            ScanAction::None
        ));
        assert!(tracker.has_pointer_hit());

        // Pressing Shift while stationary triggers lookup immediately.
        assert!(matches!(
            tracker.on_modifiers_changed(shift, &cfg),
            ScanAction::Lookup(_)
        ));

        // Moving inside the same word ("hola") while still holding Shift is deduplicated.
        assert!(matches!(
            tracker.on_hover_hit(Some(make_hit("hola mundo", 2, shift, false)), &cfg),
            ScanAction::None
        ));

        // Moving to a different word triggers lookup again.
        assert!(matches!(
            tracker.on_hover_hit(Some(make_hit("hola mundo", 6, shift, false)), &cfg),
            ScanAction::Lookup(_)
        ));
    }

    #[test]
    fn mouse_button_down_suppresses_scan_for_drag_selection() {
        let mut tracker = HoverScanTracker::new();
        let cfg = HoverScanConfig {
            enabled: true,
            trigger: HoverScanTrigger::Shift,
            debounce_ms: 0,
        };
        let shift = Modifiers {
            shift: true,
            ..Default::default()
        };

        assert!(matches!(
            tracker.on_hover_hit(Some(make_hit("espanol", 0, shift, true)), &cfg),
            ScanAction::None
        ));
        assert!(matches!(
            tracker.on_modifiers_changed(shift, &cfg),
            ScanAction::None
        ));
    }

    #[test]
    fn auto_mode_triggers_without_modifier_and_reset_reopens() {
        let mut tracker = HoverScanTracker::new();
        let cfg = HoverScanConfig {
            enabled: true,
            trigger: HoverScanTrigger::Auto,
            debounce_ms: 0,
        };

        assert!(matches!(
            tracker.on_hover_hit(Some(make_hit("食べる", 0, Modifiers::default(), false)), &cfg),
            ScanAction::Lookup(_)
        ));
        // Duplicate on same char suppressed until reset.
        assert!(matches!(
            tracker.on_hover_hit(Some(make_hit("食べる", 0, Modifiers::default(), false)), &cfg),
            ScanAction::None
        ));
        tracker.reset_dispatched();
        assert!(matches!(
            tracker.on_hover_hit(Some(make_hit("食べる", 0, Modifiers::default(), false)), &cfg),
            ScanAction::Lookup(_)
        ));
    }
}
