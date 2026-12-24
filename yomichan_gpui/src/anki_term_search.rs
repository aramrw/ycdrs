use std::sync::Arc;

use gpui_kit::{
    App, AppContext as _, AsyncApp, Context, ElementId, Entity, EventEmitter, InteractiveElement,
    IntoElement, MouseButton, ParentElement, Render, SharedString, Styled, Subscription,
    WeakEntity, Window,
    assets::IconName,
    component::{
        ActiveTheme as _, Disableable as _, Icon, Sizable as _,
        button::{Button, ButtonVariants as _},
        h_flex,
        input::{Input, InputEvent, InputState},
        menu::{DropdownMenu as _, PopupMenuItem},
        v_flex,
    },
    div, px,
};
pub use yomichan_rs::anki::AnkiNoteMatch;

use crate::service::SharedYomichan;

/// Blocking callback invoked on a background thread when the user clicks the search icon.
pub type AnkiNoteSearchFn =
    Arc<dyn Fn(&str) -> Result<Vec<AnkiNoteMatch>, String> + Send + Sync>;

/// Visual presentation preset for [`AnkiTermSearchInput`].
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum AnkiTermInputStyle {
    #[default]
    Default,
    LargeTitle,
}

/// Events emitted by [`AnkiTermSearchInput`] to its host view.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum AnkiTermSearchEvent {
    ValueChanged(String),
    TargetChanged(Option<AnkiNoteMatch>),
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
enum SearchState {
    #[default]
    Idle,
    Searching {
        query: String,
    },
    Found {
        matches: Vec<AnkiNoteMatch>,
        selected_idx: usize,
    },
    NotFound {
        query: String,
    },
    Error(String),
}

/// Reusable word input with an inline Anki search suffix button and match indicator bar.
///
/// Only queries Anki when the user explicitly clicks the search icon; typing clears any
/// previously matched note target without issuing background queries.
pub struct AnkiTermSearchInput {
    id_prefix: SharedString,
    input: Entity<InputState>,
    search_fn: AnkiNoteSearchFn,
    style: AnkiTermInputStyle,
    search_state: SearchState,
    search_gen: u64,
    programmatic_update: bool,
    _input_sub: Subscription,
}

impl EventEmitter<AnkiTermSearchEvent> for AnkiTermSearchInput {}

impl AnkiTermSearchInput {
    pub fn new(
        id_prefix: impl Into<SharedString>,
        initial_value: impl Into<String>,
        placeholder: impl Into<SharedString>,
        search_fn: AnkiNoteSearchFn,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let initial_value = initial_value.into();
        let placeholder = placeholder.into();
        let input = cx.new(|cx| {
            let mut st = InputState::new(window, cx).placeholder(placeholder);
            st.set_value(initial_value, window, cx);
            st
        });

        let input_sub = cx.subscribe(&input, |this, state, ev: &InputEvent, cx| {
            if !matches!(ev, InputEvent::Change) || this.programmatic_update {
                return;
            }
            let val = state.read(cx).value().to_string();
            let had_target = this.selected_target().is_some();
            if !matches!(this.search_state, SearchState::Idle) {
                this.search_gen = this.search_gen.wrapping_add(1);
                this.search_state = SearchState::Idle;
                if had_target {
                    cx.emit(AnkiTermSearchEvent::TargetChanged(None));
                }
                cx.notify();
            }
            cx.emit(AnkiTermSearchEvent::ValueChanged(val));
        });

        Self {
            id_prefix: id_prefix.into(),
            input,
            search_fn,
            style: AnkiTermInputStyle::Default,
            search_state: SearchState::Idle,
            search_gen: 0,
            programmatic_update: false,
            _input_sub: input_sub,
        }
    }

    pub fn with_style(mut self, style: AnkiTermInputStyle) -> Self {
        self.style = style;
        self
    }

    pub fn value(&self, cx: &App) -> String {
        self.input.read(cx).value().to_string()
    }

    pub fn set_value(
        &mut self,
        value: String,
        clear_match: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let had_target = self.selected_target().is_some();
        self.programmatic_update = true;
        self.input.update(cx, |st, cx| {
            st.set_value(value, window, cx);
        });
        self.programmatic_update = false;

        if clear_match && !matches!(self.search_state, SearchState::Idle) {
            self.search_gen = self.search_gen.wrapping_add(1);
            self.search_state = SearchState::Idle;
            if had_target {
                cx.emit(AnkiTermSearchEvent::TargetChanged(None));
            }
        }
        cx.notify();
    }

    pub fn selected_target(&self) -> Option<&AnkiNoteMatch> {
        match &self.search_state {
            SearchState::Found {
                matches,
                selected_idx,
            } => matches.get(*selected_idx),
            _ => None,
        }
    }

    pub fn clear_target(&mut self, cx: &mut Context<Self>) {
        let had_target = self.selected_target().is_some();
        self.search_gen = self.search_gen.wrapping_add(1);
        if !matches!(self.search_state, SearchState::Idle) {
            self.search_state = SearchState::Idle;
            if had_target {
                cx.emit(AnkiTermSearchEvent::TargetChanged(None));
            }
            cx.notify();
        }
    }

    pub fn select_match(&mut self, idx: usize, cx: &mut Context<Self>) {
        let next_target = if let SearchState::Found {
            matches,
            selected_idx,
        } = &mut self.search_state
        {
            if idx < matches.len() && *selected_idx != idx {
                *selected_idx = idx;
                Some(matches[idx].clone())
            } else {
                None
            }
        } else {
            None
        };

        if let Some(target) = next_target {
            cx.emit(AnkiTermSearchEvent::TargetChanged(Some(target)));
            cx.notify();
        }
    }

    pub fn trigger_search(&mut self, cx: &mut Context<Self>) {
        let query = self.input.read(cx).value().trim().to_string();
        if query.is_empty() {
            return;
        }

        let had_target = self.selected_target().is_some();
        self.search_gen = self.search_gen.wrapping_add(1);
        let gen = self.search_gen;
        self.search_state = SearchState::Searching {
            query: query.clone(),
        };
        if had_target {
            cx.emit(AnkiTermSearchEvent::TargetChanged(None));
        }
        cx.notify();

        let search_fn = self.search_fn.clone();
        cx.spawn(move |this: WeakEntity<Self>, cx: &mut AsyncApp| {
            let mut cx = cx.clone();
            async move {
                let query_bg = query.clone();
                let res = cx
                    .background_executor()
                    .spawn(async move { search_fn(&query_bg) })
                    .await;

                let _ = this.update(&mut cx, |this, cx| {
                    if this.search_gen != gen {
                        return;
                    }
                    match res {
                        Ok(matches) if matches.is_empty() => {
                            this.search_state = SearchState::NotFound { query };
                            cx.emit(AnkiTermSearchEvent::TargetChanged(None));
                        }
                        Ok(matches) => {
                            let first = matches[0].clone();
                            this.search_state = SearchState::Found {
                                matches,
                                selected_idx: 0,
                            };
                            cx.emit(AnkiTermSearchEvent::TargetChanged(Some(first)));
                        }
                        Err(err) => {
                            this.search_state = SearchState::Error(err);
                            cx.emit(AnkiTermSearchEvent::TargetChanged(None));
                        }
                    }
                    cx.notify();
                });
            }
        })
        .detach();
    }
}

impl Render for AnkiTermSearchInput {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let muted = cx.theme().muted_foreground;
        let success = cx.theme().success;
        let danger = cx.theme().danger;
        let is_searching = matches!(self.search_state, SearchState::Searching { .. });
        let is_found = matches!(self.search_state, SearchState::Found { .. });
        let is_blank = self.input.read(cx).value().trim().is_empty();

        let suffix_icon = if is_searching {
            Icon::new(IconName::LoaderCircle).text_color(muted)
        } else if is_found {
            Icon::new(IconName::Search).text_color(success)
        } else {
            Icon::new(IconName::Search).text_color(muted)
        };

        let search_btn = div()
            .on_mouse_down(MouseButton::Left, |_, _, cx| {
                cx.stop_propagation();
            })
            .child(
                Button::new(ElementId::Name(format!("{}-search-btn", self.id_prefix).into()))
                    .ghost()
                    .xsmall()
                    .disabled(is_searching || is_blank)
                    .icon(suffix_icon)
                    .tooltip("Search Anki for existing note")
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.trigger_search(cx);
                    })),
            );

        let mut input = Input::new(&self.input).suffix(search_btn);
        if self.style == AnkiTermInputStyle::LargeTitle {
            input = input
                .large()
                .text_xl()
                .font_weight(gpui_kit::FontWeight::SEMIBOLD);
        }

        let status_row = match &self.search_state {
            SearchState::Idle => None,
            SearchState::Searching { .. } => Some(
                h_flex()
                    .items_center()
                    .gap_1()
                    .text_xs()
                    .text_color(muted)
                    .child(Icon::new(IconName::LoaderCircle).xsmall().text_color(muted))
                    .child("Searching Anki…")
                    .into_any_element(),
            ),
            SearchState::Found {
                matches,
                selected_idx,
            } => {
                let matched = matches.get(*selected_idx).cloned();
                matched.map(|m| {
                    let count = matches.len();
                    let current_idx = *selected_idx;
                    let mut row = h_flex()
                        .items_center()
                        .gap_1()
                        .min_w(px(0.0))
                        .child(Icon::new(IconName::Check).xsmall().text_color(success))
                        .child(
                            div()
                                .flex_1()
                                .min_w(px(0.0))
                                .truncate()
                                .text_xs()
                                .text_color(success)
                                .child(SharedString::from(format!(
                                    "Found {} in Anki ({})",
                                    m.term, m.note_id
                                ))),
                        );

                    if count > 1 {
                        let entity = cx.entity().clone();
                        let all_matches = matches.clone();
                        row = row.child(
                            Button::new(ElementId::Name(
                                format!("{}-match-picker", self.id_prefix).into(),
                            ))
                            .outline()
                            .xsmall()
                            .label(format!("{}/{}", current_idx + 1, count))
                            .dropdown_menu(move |mut menu, _, _| {
                                for (idx, item) in all_matches.iter().enumerate() {
                                    let is_selected = idx == current_idx;
                                    let label = match item.sentence_preview.as_deref() {
                                        Some(preview) if !preview.is_empty() => format!(
                                            "{} ({}) — {}",
                                            item.term, item.note_id, preview
                                        ),
                                        _ => format!("{} ({})", item.term, item.note_id),
                                    };
                                    let entity = entity.clone();
                                    menu = menu.item(
                                        PopupMenuItem::new(label)
                                            .checked(is_selected)
                                            .on_click(move |_, _, cx| {
                                                entity.update(cx, |this, cx| {
                                                    this.select_match(idx, cx);
                                                });
                                            }),
                                    );
                                }
                                menu
                            }),
                        );
                    }

                    row.child(
                        Button::new(ElementId::Name(
                            format!("{}-clear-match", self.id_prefix).into(),
                        ))
                        .ghost()
                        .xsmall()
                        .icon(Icon::new(IconName::Close).xsmall())
                        .tooltip("Clear Anki match")
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.clear_target(cx);
                        })),
                    )
                    .into_any_element()
                })
            }
            SearchState::NotFound { query } => Some(
                div()
                    .w_full()
                    .truncate()
                    .text_xs()
                    .text_color(muted)
                    .child(SharedString::from(format!("Not found in Anki: {query}")))
                    .into_any_element(),
            ),
            SearchState::Error(msg) => Some(
                div()
                    .w_full()
                    .truncate()
                    .text_xs()
                    .text_color(danger)
                    .child(SharedString::from(format!("Anki search error: {msg}")))
                    .into_any_element(),
            ),
        };

        let mut col = v_flex().w_full().gap_1().child(input);
        if let Some(status) = status_row {
            col = col.child(status);
        }
        col
    }
}

/// Builds an [`AnkiNoteSearchFn`] backed directly by a local [`SharedYomichan`] instance.
pub fn yomichan_anki_search_fn(ycd: SharedYomichan) -> AnkiNoteSearchFn {
    Arc::new(move |term: &str| {
        ycd.0
            .read()
            .anki()
            .find_notes_by_term(term)
            .map_err(|e| e.to_string())
    })
}

/// Builds an [`AnkiNoteSearchFn`] backed by a remote `yomichan-app` host over [`yomichan_ipc::IpcClient`].
pub fn ipc_anki_search_fn(client: yomichan_ipc::IpcClient) -> AnkiNoteSearchFn {
    Arc::new(move |term: &str| client.find_anki_notes(term).map_err(|e| e.to_string()))
}
