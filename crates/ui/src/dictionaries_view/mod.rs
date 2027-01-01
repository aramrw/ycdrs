mod card;
mod groups;
mod header;
mod list;
mod modal;

use std::path::PathBuf;
use std::time::Duration;

use gpui_kit::{
    AppContext as _, Context, DragMoveEvent, Entity, EventEmitter, FocusHandle, Focusable,
    InteractiveElement, IntoElement, ParentElement, PathPromptOptions, Render, SharedString,
    Styled, Subscription, Window,
    assets::IconName,
    component::{
        ActiveTheme, Icon, Sizable,
        input::{InputEvent, InputState},
        notification::Notification,
        scroll::ScrollableElement,
        tag::Tag,
        h_flex, v_flex,
    },
    div, px,
};
use rapidhash::HashMapExt as _;
use tokio::sync::mpsc as async_mpsc;
use yomichan_rs::database::DictionarySummary;
use yomichan_rs::database::dictionary_importer::ImportProgress;
use yomichan_rs::translator::types::FindTermsSortOrder;

use crate::service::SharedYomichan;
use crate::toast::push_toast;
use crate::{DictGroup, FastHashMap, SharedUiSettings};

use groups::{
    InsertSide, ModalDictDrag, TopLevelDrag, TopSlot, add_dict_to_group, create_group_from_pair,
    find_dict_group, flatten_slots, reconcile_groups, remove_dict_from_group, reorder_top_item,
    reorder_within_group, ungroup,
};
use header::render_header;
use list::{render_dict_list, render_import_progress};
use modal::render_group_modal;

/// Events emitted by [`DictionariesView`] when installed dictionaries or their priority change.
#[derive(Clone, Debug)]
pub enum DictionariesViewEvent {
    Changed,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) enum HoverTarget {
    DictCard(String),
    GroupCard(String),
    UnfoldedMember { group_id: String, title: String },
}

#[derive(Clone, Debug)]
pub(super) struct DragHoverState {
    pub target: HoverTarget,
    pub insert_side: InsertSide,
    pub group_intent: bool,
    pub outline_progress: f32,
    pub gen: u64,
}

struct DragPreviewCard {
    label: String,
    is_group: bool,
    count: Option<usize>,
}

impl DragPreviewCard {
    fn from_top(drag: &TopLevelDrag) -> Self {
        match drag {
            TopLevelDrag::Dict { title } => Self {
                label: title.clone(),
                is_group: false,
                count: None,
            },
            TopLevelDrag::Group { name, count, .. } => Self {
                label: name.clone(),
                is_group: true,
                count: Some(*count),
            },
        }
    }

    fn from_modal(drag: &ModalDictDrag) -> Self {
        Self {
            label: drag.title.clone(),
            is_group: false,
            count: None,
        }
    }
}

impl Render for DragPreviewCard {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let fg = cx.theme().foreground;
        let bg = cx.theme().background;
        let primary = cx.theme().primary;

        let mut row = h_flex()
            .items_center()
            .gap_2()
            .px_3()
            .py_2()
            .max_w(px(280.0))
            .rounded_lg()
            .border_1()
            .border_color(primary)
            .bg(bg.opacity(0.95))
            .shadow_lg()
            .child(
                Icon::new(if self.is_group {
                    IconName::Folder
                } else {
                    IconName::GripVertical
                })
                .small()
                .text_color(primary),
            )
            .child(
                div()
                    .text_sm()
                    .font_weight(gpui_kit::FontWeight::SEMIBOLD)
                    .text_color(fg)
                    .truncate()
                    .child(SharedString::from(self.label.clone())),
            );

        if let Some(count) = self.count {
            row = row.child(
                Tag::secondary()
                    .small()
                    .child(SharedString::from(format!("{count}"))),
            );
        }

        row
    }
}

/// Dictionaries management page: import Yomitan `.zip` archives with live progress meter,
/// toggle enabled state, reorder lookup priority via drag-and-drop, and organize dictionaries
/// into persistent collapsible groups.
pub struct DictionariesView {
    ycd: SharedYomichan,
    ui_settings: Option<SharedUiSettings>,
    active_profile: String,
    pub(super) summaries: Vec<DictionarySummary>,
    pub(super) enabled_map: FastHashMap<String, bool>,
    pub(super) sort_frequency_dictionary: Option<String>,
    pub(super) sort_frequency_dictionary_order: FindTermsSortOrder,
    groups: Vec<DictGroup>,
    slots: Vec<TopSlot>,
    hover_gen: u64,
    hover_state: Option<DragHoverState>,
    modal_group_id: Option<String>,
    modal_name_input: Option<Entity<InputState>>,
    modal_name_sub: Option<Subscription>,
    modal_focus_handle: FocusHandle,
    modal_hover: Option<(String, InsertSide)>,
    importing: bool,
    import_progress: Option<ImportProgress>,
}

impl EventEmitter<DictionariesViewEvent> for DictionariesView {}

impl DictionariesView {
    pub fn new(ycd: SharedYomichan, _window: &mut Window, cx: &mut Context<Self>) -> Self {
        let mut view = Self {
            ycd,
            ui_settings: None,
            active_profile: "Default".to_string(),
            summaries: Vec::new(),
            enabled_map: FastHashMap::new(),
            sort_frequency_dictionary: None,
            sort_frequency_dictionary_order: FindTermsSortOrder::Ascending,
            groups: Vec::new(),
            slots: Vec::new(),
            hover_gen: 0,
            hover_state: None,
            modal_group_id: None,
            modal_name_input: None,
            modal_name_sub: None,
            modal_focus_handle: cx.focus_handle(),
            modal_hover: None,
            importing: false,
            import_progress: None,
        };
        view.reload_from_db();
        view
    }

    /// Attaches persisted [`SharedUiSettings`] so collapsible dictionary groups load and save
    /// to `ui_settings.toml`.
    pub fn with_ui_settings(mut self, ui_settings: SharedUiSettings) -> Self {
        self.ui_settings = Some(ui_settings);
        self.reload_from_db();
        self
    }

    pub fn reload_from_db(&mut self) {
        let guard = self.ycd.0.read();
        {
            let opts_ptr = guard.options();
            let opts = opts_ptr.read();
            self.active_profile = opts
                .profiles
                .get_index(opts.current_profile)
                .map(|(k, _)| k.clone())
                .unwrap_or_else(|| "Default".to_string());
        }

        let mut summaries = guard.dictionary_summaries().unwrap_or_default();
        let (profile_order, enabled_map, sort_freq_dict, sort_freq_order) = guard
            .with_profile(|p| {
                let order: Vec<String> = p.dictionaries().keys().cloned().collect();
                let enabled: FastHashMap<String, bool> = p
                    .dictionaries()
                    .iter()
                    .map(|(k, v)| (k.clone(), v.enabled))
                    .collect();
                (
                    order,
                    enabled,
                    p.options().general.sort_frequency_dictionary.clone(),
                    p.options().general.sort_frequency_dictionary_order,
                )
            })
            .unwrap_or_else(|_| {
                (
                    Vec::new(),
                    FastHashMap::new(),
                    None,
                    FindTermsSortOrder::Ascending,
                )
            });

        if !profile_order.is_empty() {
            let mut pos: FastHashMap<&str, usize> = FastHashMap::with_capacity(profile_order.len());
            for (idx, name) in profile_order.iter().enumerate() {
                pos.entry(name.as_str()).or_insert(idx);
            }
            summaries.sort_by_key(|s| pos.get(s.title.as_str()).copied().unwrap_or(usize::MAX));
        }

        self.summaries = summaries;
        self.enabled_map = enabled_map;
        self.sort_frequency_dictionary = sort_freq_dict;
        self.sort_frequency_dictionary_order = sort_freq_order;

        let flat_titles: Vec<String> = self.summaries.iter().map(|s| s.title.clone()).collect();
        self.groups = self
            .ui_settings
            .as_ref()
            .map(|u| u.global_dictionary_groups())
            .unwrap_or_default();
        self.slots = reconcile_groups(&flat_titles, &mut self.groups);
        if let Some(ui) = &self.ui_settings {
            for group in &mut self.groups {
                group.collapsed =
                    ui.is_group_collapsed(&self.active_profile, &group.id, group.collapsed);
            }
        }

        if let Some(gid) = &self.modal_group_id {
            if !self.groups.iter().any(|g| &g.id == gid) {
                self.modal_group_id = None;
                self.modal_name_input = None;
                self.modal_name_sub = None;
                self.modal_hover = None;
            }
        }
    }

    fn persist_groups_only(&self) {
        if let Some(ui) = &self.ui_settings {
            ui.set_global_dictionary_groups(self.groups.clone());
        }
    }

    fn persist_order_and_groups(&mut self, cx: &mut Context<Self>) {
        let flat = flatten_slots(&self.slots, &self.groups);
        let mut pos: FastHashMap<&str, usize> = FastHashMap::with_capacity(flat.len());
        for (idx, title) in flat.iter().enumerate() {
            pos.entry(title.as_str()).or_insert(idx);
        }
        self.summaries
            .sort_by_key(|s| pos.get(s.title.as_str()).copied().unwrap_or(usize::MAX));

        {
            let guard = self.ycd.0.read();
            let _ = guard.reorder_dictionaries(&flat);
            let _ = guard.save_settings();
        }
        self.persist_groups_only();
        cx.emit(DictionariesViewEvent::Changed);
        cx.notify();
    }

    fn spawn_outline_animation(&self, gen: u64, dwell_ms: u64, window: &mut Window, cx: &mut Context<Self>) {
        cx.spawn_in(window, async move |this, cx| {
            if dwell_ms > 0 {
                cx.background_executor()
                    .timer(Duration::from_millis(dwell_ms))
                    .await;
            }

            let still_hovering = this
                .update(cx, |this, cx| {
                    if !cx.has_active_drag() {
                        return false;
                    }
                    let Some(h) = this.hover_state.as_mut() else {
                        return false;
                    };
                    if h.gen != gen {
                        return false;
                    }
                    h.group_intent = true;
                    h.outline_progress = 0.08;
                    cx.notify();
                    true
                })
                .unwrap_or(false);

            if !still_hovering {
                return;
            }

            const STEPS: usize = 12;
            for step in 1..=STEPS {
                cx.background_executor()
                    .timer(Duration::from_millis(15))
                    .await;
                let t = step as f32 / STEPS as f32;
                let eased = 1.0 - (1.0 - t).powi(3);
                let keep_going = this
                    .update(cx, |this, cx| {
                        if !cx.has_active_drag() {
                            return false;
                        }
                        let Some(h) = this.hover_state.as_mut() else {
                            return false;
                        };
                        if h.gen != gen || !h.group_intent {
                            return false;
                        }
                        h.outline_progress = eased;
                        cx.notify();
                        true
                    })
                    .unwrap_or(false);
                if !keep_going {
                    break;
                }
            }
        })
        .detach();
    }

    pub(super) fn on_drag_move_dict_card(
        &mut self,
        target_title: &str,
        ev: &DragMoveEvent<TopLevelDrag>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if !ev.bounds.contains(&ev.event.position) {
            if self
                .hover_state
                .as_ref()
                .is_some_and(|h| matches!(&h.target, HoverTarget::DictCard(t) if t == target_title))
            {
                self.hover_state = None;
                cx.notify();
            }
            return;
        }

        let dragged = ev.drag(cx);
        if matches!(dragged, TopLevelDrag::Dict { title } if title == target_title) {
            return;
        }

        let rel_x = if ev.bounds.size.width > px(0.0) {
            ((ev.event.position.x - ev.bounds.origin.x) / ev.bounds.size.width).clamp(0.0, 1.0)
        } else {
            0.5
        };
        let side = if rel_x < 0.5 {
            InsertSide::Before
        } else {
            InsertSide::After
        };
        let eligible_for_group = matches!(dragged, TopLevelDrag::Dict { .. });

        let already_hovering = self
            .hover_state
            .as_ref()
            .is_some_and(|h| matches!(&h.target, HoverTarget::DictCard(t) if t == target_title));

        if !already_hovering {
            self.hover_gen = self.hover_gen.wrapping_add(1);
            let gen = self.hover_gen;
            self.hover_state = Some(DragHoverState {
                target: HoverTarget::DictCard(target_title.to_string()),
                insert_side: side,
                group_intent: false,
                outline_progress: 0.0,
                gen,
            });
            cx.notify();
            if eligible_for_group {
                self.spawn_outline_animation(gen, 600, window, cx);
            }
        } else if let Some(h) = self.hover_state.as_mut() {
            if !h.group_intent && h.insert_side != side {
                h.insert_side = side;
                cx.notify();
            }
        }
    }

    pub(super) fn on_drag_move_group_card(
        &mut self,
        group_id: &str,
        ev: &DragMoveEvent<TopLevelDrag>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if !ev.bounds.contains(&ev.event.position) {
            if self
                .hover_state
                .as_ref()
                .is_some_and(|h| matches!(&h.target, HoverTarget::GroupCard(id) if id == group_id))
            {
                self.hover_state = None;
                cx.notify();
            }
            return;
        }

        let dragged = ev.drag(cx);
        if matches!(dragged, TopLevelDrag::Group { id, .. } if id == group_id) {
            return;
        }

        let rel_x = if ev.bounds.size.width > px(0.0) {
            ((ev.event.position.x - ev.bounds.origin.x) / ev.bounds.size.width).clamp(0.0, 1.0)
        } else {
            0.5
        };
        let side = if rel_x < 0.5 {
            InsertSide::Before
        } else {
            InsertSide::After
        };

        let can_add_to_group = match dragged {
            TopLevelDrag::Dict { title } => {
                find_dict_group(&self.groups, title) != Some(group_id)
                    && (0.20..=0.80).contains(&rel_x)
            }
            TopLevelDrag::Group { .. } => false,
        };

        let same_target = self
            .hover_state
            .as_ref()
            .is_some_and(|h| matches!(&h.target, HoverTarget::GroupCard(id) if id == group_id));
        let was_group_intent = same_target
            && self
                .hover_state
                .as_ref()
                .is_some_and(|h| h.group_intent);

        if can_add_to_group {
            if !was_group_intent {
                self.hover_gen = self.hover_gen.wrapping_add(1);
                let gen = self.hover_gen;
                self.hover_state = Some(DragHoverState {
                    target: HoverTarget::GroupCard(group_id.to_string()),
                    insert_side: side,
                    group_intent: true,
                    outline_progress: 0.08,
                    gen,
                });
                cx.notify();
                self.spawn_outline_animation(gen, 0, window, cx);
            }
        } else if !same_target
            || was_group_intent
            || self
                .hover_state
                .as_ref()
                .is_some_and(|h| h.insert_side != side)
        {
            self.hover_gen = self.hover_gen.wrapping_add(1);
            let gen = self.hover_gen;
            self.hover_state = Some(DragHoverState {
                target: HoverTarget::GroupCard(group_id.to_string()),
                insert_side: side,
                group_intent: false,
                outline_progress: 0.0,
                gen,
            });
            cx.notify();
        }
    }

    pub(super) fn on_drag_move_unfolded_member(
        &mut self,
        group_id: &str,
        target_title: &str,
        ev: &DragMoveEvent<TopLevelDrag>,
        cx: &mut Context<Self>,
    ) {
        if !ev.bounds.contains(&ev.event.position) {
            if self.hover_state.as_ref().is_some_and(|h| {
                matches!(
                    &h.target,
                    HoverTarget::UnfoldedMember { group_id: gid, title }
                        if gid == group_id && title == target_title
                )
            }) {
                self.hover_state = None;
                cx.notify();
            }
            return;
        }

        let dragged = ev.drag(cx);
        if matches!(dragged, TopLevelDrag::Dict { title } if title == target_title) {
            return;
        }
        if matches!(dragged, TopLevelDrag::Group { id, .. } if id == group_id) {
            return;
        }

        let rel_x = if ev.bounds.size.width > px(0.0) {
            ((ev.event.position.x - ev.bounds.origin.x) / ev.bounds.size.width).clamp(0.0, 1.0)
        } else {
            0.5
        };
        let side = if rel_x < 0.5 {
            InsertSide::Before
        } else {
            InsertSide::After
        };

        let needs_update = !self.hover_state.as_ref().is_some_and(|h| {
            matches!(
                &h.target,
                HoverTarget::UnfoldedMember { group_id: gid, title }
                    if gid == group_id && title == target_title
            ) && h.insert_side == side
        });
        if needs_update {
            self.hover_gen = self.hover_gen.wrapping_add(1);
            let gen = self.hover_gen;
            self.hover_state = Some(DragHoverState {
                target: HoverTarget::UnfoldedMember {
                    group_id: group_id.to_string(),
                    title: target_title.to_string(),
                },
                insert_side: side,
                group_intent: false,
                outline_progress: 0.0,
                gen,
            });
            cx.notify();
        }
    }

    pub(super) fn on_drop_dict_card(
        &mut self,
        target_title: String,
        drag: &TopLevelDrag,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let hover = self.hover_state.take();
        let group_intent = hover.as_ref().is_some_and(|h| {
            h.group_intent && matches!(&h.target, HoverTarget::DictCard(t) if t == &target_title)
        });

        if group_intent {
            if let TopLevelDrag::Dict { title: dragged } = drag {
                if let Some(new_gid) =
                    create_group_from_pair(&mut self.slots, &mut self.groups, &target_title, dragged)
                {
                    let name = self
                        .groups
                        .iter()
                        .find(|g| g.id == new_gid)
                        .map(|g| g.name.clone())
                        .unwrap_or_else(|| "Group".to_string());
                    self.persist_order_and_groups(cx);
                    push_toast(
                        window,
                        cx,
                        Notification::info(format!("Created '{name}' with 2 dictionaries.")),
                    );
                    return;
                }
            }
        }

        let side = hover
            .filter(|h| matches!(&h.target, HoverTarget::DictCard(t) if t == &target_title))
            .map(|h| h.insert_side)
            .unwrap_or(InsertSide::Before);

        if reorder_top_item(
            &mut self.slots,
            &mut self.groups,
            drag,
            &TopSlot::Single(target_title),
            side,
        ) {
            self.persist_order_and_groups(cx);
        } else {
            cx.notify();
        }
    }

    pub(super) fn on_drop_group_card(
        &mut self,
        group_id: String,
        drag: &TopLevelDrag,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let hover = self.hover_state.take();
        let group_intent = hover.as_ref().is_some_and(|h| {
            h.group_intent && matches!(&h.target, HoverTarget::GroupCard(id) if id == &group_id)
        });

        if group_intent {
            if let TopLevelDrag::Dict { title: dragged } = drag {
                if add_dict_to_group(&mut self.slots, &mut self.groups, &group_id, dragged) {
                    let group_name = self
                        .groups
                        .iter()
                        .find(|g| g.id == group_id)
                        .map(|g| g.name.clone())
                        .unwrap_or_else(|| "group".to_string());
                    self.persist_order_and_groups(cx);
                    push_toast(
                        window,
                        cx,
                        Notification::info(format!("Added '{dragged}' to '{group_name}'.")),
                    );
                    return;
                }
            }
        }

        let side = hover
            .filter(|h| matches!(&h.target, HoverTarget::GroupCard(id) if id == &group_id))
            .map(|h| h.insert_side)
            .unwrap_or(InsertSide::Before);

        if reorder_top_item(
            &mut self.slots,
            &mut self.groups,
            drag,
            &TopSlot::Group(group_id),
            side,
        ) {
            self.persist_order_and_groups(cx);
        } else {
            cx.notify();
        }
    }

    pub(super) fn on_drop_unfolded_member(
        &mut self,
        group_id: String,
        target_title: String,
        drag: &TopLevelDrag,
        cx: &mut Context<Self>,
    ) {
        let hover = self.hover_state.take();
        let side = hover
            .filter(|h| {
                matches!(
                    &h.target,
                    HoverTarget::UnfoldedMember { group_id: gid, title }
                        if gid == &group_id && title == &target_title
                )
            })
            .map(|h| h.insert_side)
            .unwrap_or(InsertSide::Before);

        match drag {
            TopLevelDrag::Dict { title: dragged } => {
                if dragged == &target_title {
                    cx.notify();
                    return;
                }
                let in_same_group = find_dict_group(&self.groups, dragged) == Some(group_id.as_str());
                let changed = if in_same_group {
                    reorder_within_group(&mut self.groups, &group_id, dragged, &target_title, side)
                } else if add_dict_to_group(&mut self.slots, &mut self.groups, &group_id, dragged) {
                    reorder_within_group(&mut self.groups, &group_id, dragged, &target_title, side);
                    true
                } else {
                    false
                };
                if changed {
                    self.persist_order_and_groups(cx);
                } else {
                    cx.notify();
                }
            }
            TopLevelDrag::Group { .. } => {
                if reorder_top_item(
                    &mut self.slots,
                    &mut self.groups,
                    drag,
                    &TopSlot::Group(group_id),
                    side,
                ) {
                    self.persist_order_and_groups(cx);
                } else {
                    cx.notify();
                }
            }
        }
    }

    pub(super) fn toggle_group_collapsed(&mut self, group_id: &str, cx: &mut Context<Self>) {
        if let Some(group) = self.groups.iter_mut().find(|g| g.id == group_id) {
            group.collapsed = !group.collapsed;
            if let Some(ui) = &self.ui_settings {
                ui.set_group_collapsed(&self.active_profile, group_id, group.collapsed);
            }
            cx.notify();
        }
    }

    pub(super) fn set_group_all_enabled(
        &mut self,
        group_id: &str,
        enabled: bool,
        cx: &mut Context<Self>,
    ) {
        let Some(members) = self
            .groups
            .iter()
            .find(|g| g.id == group_id)
            .map(|g| g.members.clone())
        else {
            return;
        };

        for name in &members {
            self.enabled_map.insert(name.clone(), enabled);
        }

        let clear_sort_freq = !enabled
            && self
                .sort_frequency_dictionary
                .as_ref()
                .is_some_and(|sel| members.iter().any(|m| m == sel));
        if clear_sort_freq {
            self.sort_frequency_dictionary = None;
        }

        {
            let guard = self.ycd.0.read();
            let _ = guard.with_profile_mut(|p| {
                for name in &members {
                    let entry = p
                        .dictionaries_mut()
                        .entry(name.clone())
                        .or_insert_with(|| {
                            yomichan_rs::settings::core::DictionaryOptions::new(name.clone())
                        });
                    entry.enabled = enabled;
                }
                if clear_sort_freq {
                    p.options_mut().general.sort_frequency_dictionary = None;
                }
            });
            let _ = guard.save_settings();
        }
        cx.emit(DictionariesViewEvent::Changed);
        cx.notify();
    }

    pub(super) fn pop_dict_out_of_group(
        &mut self,
        group_id: &str,
        dict_title: &str,
        cx: &mut Context<Self>,
    ) {
        if remove_dict_from_group(&mut self.slots, &mut self.groups, group_id, dict_title) {
            if !self.groups.iter().any(|g| g.id == group_id)
                && self.modal_group_id.as_deref() == Some(group_id)
            {
                self.modal_group_id = None;
                self.modal_name_input = None;
                self.modal_name_sub = None;
                self.modal_hover = None;
            }
            self.persist_order_and_groups(cx);
        }
    }

    pub(super) fn ungroup_by_id(&mut self, group_id: &str, cx: &mut Context<Self>) {
        if ungroup(&mut self.slots, &mut self.groups, group_id) {
            if self.modal_group_id.as_deref() == Some(group_id) {
                self.modal_group_id = None;
                self.modal_name_input = None;
                self.modal_name_sub = None;
                self.modal_hover = None;
            }
            self.persist_order_and_groups(cx);
        }
    }

    pub(super) fn open_group_modal(
        &mut self,
        group_id: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(group_name) = self
            .groups
            .iter()
            .find(|g| g.id == group_id)
            .map(|g| g.name.clone())
        else {
            return;
        };

        let input_state = cx.new(|cx| {
            let mut state = InputState::new(window, cx).placeholder("Group name…");
            state.set_value(group_name, window, cx);
            state
        });

        let gid_for_sub = group_id.clone();
        let sub = cx.subscribe_in(&input_state, window, move |this, state, ev, _window, cx| {
            match ev {
                InputEvent::Change => {
                    let val = state.read(cx).value().trim().to_string();
                    if !val.is_empty() {
                        if let Some(group) = this.groups.iter_mut().find(|g| g.id == gid_for_sub) {
                            group.name = val;
                            cx.notify();
                        }
                    }
                }
                InputEvent::PressEnter { .. } | InputEvent::Blur => {
                    this.persist_groups_only();
                }
                _ => {}
            }
        });

        self.modal_group_id = Some(group_id);
        self.modal_name_input = Some(input_state);
        self.modal_name_sub = Some(sub);
        self.modal_hover = None;
        self.modal_focus_handle.focus(window, cx);
        cx.notify();
    }

    pub(super) fn close_group_modal(&mut self, cx: &mut Context<Self>) {
        if let (Some(gid), Some(input)) = (&self.modal_group_id, &self.modal_name_input) {
            let trimmed = input.read(cx).value().trim().to_string();
            if !trimmed.is_empty() {
                if let Some(group) = self.groups.iter_mut().find(|g| &g.id == gid) {
                    group.name = trimmed;
                }
            }
            self.persist_groups_only();
        }
        self.modal_group_id = None;
        self.modal_name_input = None;
        self.modal_name_sub = None;
        self.modal_hover = None;
        cx.notify();
    }

    pub(super) fn on_modal_drag_move(
        &mut self,
        target_title: &str,
        ev: &DragMoveEvent<ModalDictDrag>,
        cx: &mut Context<Self>,
    ) {
        if !ev.bounds.contains(&ev.event.position) {
            if self
                .modal_hover
                .as_ref()
                .is_some_and(|(t, _)| t == target_title)
            {
                self.modal_hover = None;
                cx.notify();
            }
            return;
        }
        if ev.drag(cx).title == target_title {
            return;
        }

        let rel_y = if ev.bounds.size.height > px(0.0) {
            ((ev.event.position.y - ev.bounds.origin.y) / ev.bounds.size.height).clamp(0.0, 1.0)
        } else {
            0.5
        };
        let side = if rel_y < 0.5 {
            InsertSide::Before
        } else {
            InsertSide::After
        };

        if self.modal_hover.as_ref() != Some(&(target_title.to_string(), side)) {
            self.modal_hover = Some((target_title.to_string(), side));
            cx.notify();
        }
    }

    pub(super) fn on_modal_drop(
        &mut self,
        target_title: String,
        drag: &ModalDictDrag,
        cx: &mut Context<Self>,
    ) {
        let side = self
            .modal_hover
            .take()
            .filter(|(t, _)| t == &target_title)
            .map(|(_, s)| s)
            .unwrap_or(InsertSide::Before);

        if reorder_within_group(
            &mut self.groups,
            &drag.group_id,
            &drag.title,
            &target_title,
            side,
        ) {
            self.persist_order_and_groups(cx);
        } else {
            cx.notify();
        }
    }

    fn import_from_picker(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.importing {
            return;
        }

        let rx = cx.prompt_for_paths(PathPromptOptions {
            files: true,
            directories: false,
            multiple: true,
            prompt: Some("Select Yomitan Dictionary (.zip)".into()),
        });

        let ycd = self.ycd.clone();
        self.importing = true;
        self.import_progress = None;
        cx.notify();

        cx.spawn_in(window, async move |this, cx| {
            let selected: Option<Vec<PathBuf>> = rx.await.ok().and_then(|r| r.ok()).flatten();
            let Some(paths) = selected.filter(|p| !p.is_empty()) else {
                let _ = this.update(cx, |this, cx| {
                    this.importing = false;
                    this.import_progress = None;
                    cx.notify();
                });
                return;
            };

            let count = paths.len();
            let (prog_tx, mut prog_rx) = async_mpsc::unbounded_channel::<ImportProgress>();

            let _ = this.update(cx, |this, cx| {
                this.import_progress = Some(ImportProgress {
                    file_index: 0,
                    total_files: count,
                    dictionary_name: String::new(),
                    stage: format!("Starting import of {count} file(s)…"),
                    percent: 2.0,
                });
                cx.notify();
            });

            // Drive live UI updates while the Rayon + SQLite import runs on a background thread.
            let ui_handle = this.clone();
            let mut ui_cx = cx.clone();
            let progress_task = ui_cx.spawn(async move |cx| {
                let mut cx = cx.clone();
                while let Some(prog) = prog_rx.recv().await {
                    let _ = ui_handle.update(&mut cx, |this, cx| {
                        this.import_progress = Some(prog);
                        cx.notify();
                    });
                }
            });

            let res = cx
                .background_executor()
                .spawn(async move {
                    ycd.0
                        .read()
                        .import_dictionaries_with_progress(&paths, move |progress| {
                            let _ = prog_tx.send(progress);
                        })
                })
                .await;

            progress_task.await;

            let _ = this.update_in(cx, |this, window, cx| {
                this.importing = false;
                this.import_progress = None;
                match res {
                    Ok(()) => {
                        this.ycd.invalidate_stylesheets();
                        this.reload_from_db();
                        push_toast(
                            window,
                            cx,
                            Notification::success(format!("Imported {count} dictionary file(s).")),
                        );
                        cx.emit(DictionariesViewEvent::Changed);
                    }
                    Err(err) => {
                        push_toast(
                            window,
                            cx,
                            Notification::error(format!("Import failed: {err}")),
                        );
                    }
                }
                cx.notify();
            });
        })
        .detach();
    }

    fn toggle_enabled(&mut self, name: String, enabled: bool, cx: &mut Context<Self>) {
        let ycd = self.ycd.clone();
        self.enabled_map.insert(name.clone(), enabled);

        let clear_sort_freq =
            !enabled && self.sort_frequency_dictionary.as_deref() == Some(name.as_str());
        if clear_sort_freq {
            self.sort_frequency_dictionary = None;
        }

        {
            let guard = ycd.0.read();
            let _ = guard.with_profile_mut(|p| {
                let entry = p
                    .dictionaries_mut()
                    .entry(name.clone())
                    .or_insert_with(|| {
                        yomichan_rs::settings::core::DictionaryOptions::new(name.clone())
                    });
                entry.enabled = enabled;
                if clear_sort_freq {
                    p.options_mut().general.sort_frequency_dictionary = None;
                }
            });
            let _ = guard.save_settings();
        }
        cx.emit(DictionariesViewEvent::Changed);
        cx.notify();
    }

    pub(super) fn set_sort_frequency_dictionary(
        &mut self,
        dict: Option<String>,
        cx: &mut Context<Self>,
    ) {
        self.sort_frequency_dictionary = dict.clone();
        {
            let guard = self.ycd.0.read();
            let _ = guard.set_sort_frequency_dictionary(dict);
            let _ = guard.save_settings();
        }
        cx.emit(DictionariesViewEvent::Changed);
        cx.notify();
    }

    pub(super) fn set_sort_frequency_dictionary_order(
        &mut self,
        order: FindTermsSortOrder,
        cx: &mut Context<Self>,
    ) {
        self.sort_frequency_dictionary_order = order;
        {
            let guard = self.ycd.0.read();
            let _ = guard.set_sort_frequency_dictionary_order(order);
            let _ = guard.save_settings();
        }
        cx.emit(DictionariesViewEvent::Changed);
        cx.notify();
    }

    fn remove_dictionary(&mut self, name: String, window: &mut Window, cx: &mut Context<Self>) {
        let ycd = self.ycd.clone();
        let display_name = name.clone();
        cx.notify();

        cx.spawn_in(window, async move |this, cx| {
            let res = cx
                .background_executor()
                .spawn(async move { ycd.0.write().remove_dictionary(&name) })
                .await;

            let _ = this.update_in(cx, |this, window, cx| {
                match res {
                    Ok(()) => {
                        this.ycd.invalidate_stylesheets();
                        this.reload_from_db();
                        this.persist_groups_only();
                        push_toast(
                            window,
                            cx,
                            Notification::success(format!("Removed '{display_name}'.")),
                        );
                        cx.emit(DictionariesViewEvent::Changed);
                    }
                    Err(err) => {
                        push_toast(
                            window,
                            cx,
                            Notification::error(format!("Remove failed: {err}")),
                        );
                    }
                }
                cx.notify();
            });
        })
        .detach();
    }
}

impl Focusable for DictionariesView {
    fn focus_handle(&self, _cx: &gpui_kit::App) -> FocusHandle {
        self.modal_focus_handle.clone()
    }
}

impl Render for DictionariesView {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        if !cx.has_active_drag() {
            self.hover_state = None;
            self.modal_hover = None;
        }

        let bg = cx.theme().background;
        let header = render_header(self, cx);
        let list = render_dict_list(self, cx);

        let mut root = v_flex()
            .relative()
            .size_full()
            .min_h(px(0.0))
            .p_4()
            .gap_3()
            .bg(bg)
            .child(header);

        if let Some(prog) = &self.import_progress {
            root = root.child(render_import_progress(prog, cx));
        }

        root = root.child(
            div()
                .id("dictionaries-scroll")
                .w_full()
                .flex_1()
                .min_h(px(0.0))
                .overflow_y_scrollbar()
                .child(list),
        );

        if self.modal_group_id.is_some() {
            root = root.child(render_group_modal(self, cx));
        }

        root
    }
}
