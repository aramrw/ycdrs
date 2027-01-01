use std::rc::Rc;

use gpui_kit::{
    AnyElement, App, ElementId, InteractiveElement, IntoElement, MouseButton, ParentElement,
    SharedString, StatefulInteractiveElement, Styled, Window,
    assets::IconName,
    component::{ActiveTheme, Icon, Sizable, h_flex, scroll::ScrollableElement, v_flex},
    div, px,
};
use yomichan_rs::audio::{AudioSource, ResolvedAudio};

use crate::term_audio::{SourceEntryState, SourceMenuItem};

/// Playback state shared by term audio trigger buttons.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum TermAudioButtonState {
    Idle,
    Loading,
    Playing(u64),
    Unavailable,
}

/// Resolution state for the Yomitan-style speaker picker hover menu.
#[derive(Clone, Debug)]
pub(crate) enum TermAudioSourcesState {
    NotLoaded,
    Loading,
    Loaded(Vec<SourceMenuItem>),
    Error(String),
}

impl TermAudioSourcesState {
    pub(crate) fn set_source_state(&mut self, source: &AudioSource, next: SourceEntryState) {
        if let Self::Loaded(items) = self {
            if let Some(item) = items.iter_mut().find(|i| &i.source == source) {
                item.state = next;
            }
        }
    }
}

pub(crate) fn term_audio_button_icon(state: TermAudioButtonState, cx: &App) -> Icon {
    match state {
        TermAudioButtonState::Idle => Icon::new(IconName::Play).text_color(cx.theme().muted_foreground),
        TermAudioButtonState::Loading => Icon::new(IconName::LoaderCircle).text_color(cx.theme().primary),
        TermAudioButtonState::Playing(_) => Icon::new(IconName::Square).text_color(cx.theme().primary),
        TermAudioButtonState::Unavailable => Icon::new(IconName::Play).text_color(cx.theme().danger),
    }
}

pub(crate) fn format_candidate_label(
    source_label: &str,
    idx: usize,
    multi: bool,
    name: Option<&str>,
) -> String {
    match (multi, name) {
        (true, Some(name)) => format!("{source_label} {}: {name}", idx + 1),
        (true, None) => format!("{source_label} {}", idx + 1),
        (false, Some(name)) => format!("{source_label}: {name}"),
        (false, None) => source_label.to_string(),
    }
}

fn speaker_menu_row(
    id: impl Into<ElementId>,
    icon: IconName,
    icon_color: gpui_kit::Hsla,
    label: impl Into<SharedString>,
    fg: gpui_kit::Hsla,
    hover_bg: Option<gpui_kit::Hsla>,
) -> gpui_kit::Stateful<gpui_kit::Div> {
    let mut row = h_flex()
        .id(id.into())
        .w_full()
        .items_center()
        .gap_1p5()
        .px_2()
        .py_1()
        .rounded_sm()
        .whitespace_nowrap()
        .text_xs()
        .text_color(fg)
        .child(Icon::new(icon).xsmall().text_color(icon_color))
        .child(label.into());
    if let Some(bg) = hover_bg {
        row = row.cursor_pointer().hover(move |s| s.bg(bg));
    }
    row
}

#[allow(clippy::too_many_arguments)]
pub(crate) fn render_term_audio_sources_menu(
    id_prefix: String,
    sources_state: TermAudioSourcesState,
    selected_url: Option<String>,
    on_trigger_load: impl FnOnce(&mut Window, &mut App) + 'static,
    on_query_source: impl Fn(AudioSource, &mut Window, &mut App) + 'static,
    on_select_candidate: impl Fn(ResolvedAudio, &mut Window, &mut App) + 'static,
    window: &mut Window,
    cx: &mut App,
) -> AnyElement {
    let item_fg = cx.theme().foreground;
    let item_muted = cx.theme().muted_foreground;
    let item_hover = cx.theme().accent;
    let item_success = cx.theme().success;
    let item_danger = cx.theme().danger;

    let body: AnyElement = match sources_state {
        TermAudioSourcesState::NotLoaded => {
            window.defer(cx, on_trigger_load);
            speaker_menu_row(
                ElementId::Name(format!("{id_prefix}-loading").into()),
                IconName::LoaderCircle,
                item_muted,
                "Loading audio sources…",
                item_muted,
                None,
            )
            .into_any_element()
        }
        TermAudioSourcesState::Loading => speaker_menu_row(
            ElementId::Name(format!("{id_prefix}-loading").into()),
            IconName::LoaderCircle,
            item_muted,
            "Loading audio sources…",
            item_muted,
            None,
        )
        .into_any_element(),
        TermAudioSourcesState::Error(msg) => div()
            .px_2()
            .py_1()
            .text_xs()
            .text_color(item_danger)
            .child(msg)
            .into_any_element(),
        TermAudioSourcesState::Loaded(items) => {
            if items.is_empty() {
                speaker_menu_row(
                    ElementId::Name(format!("{id_prefix}-empty").into()),
                    IconName::Close,
                    item_muted,
                    "No audio sources configured",
                    item_muted,
                    None,
                )
                .into_any_element()
            } else {
                let on_query = Rc::new(on_query_source);
                let on_select = Rc::new(on_select_candidate);
                let mut list = v_flex().gap_0p5().max_h(px(260.0)).overflow_y_scrollbar();
                let mut row_idx = 0usize;
                for item in items {
                    let source_label = item.source.display_name();
                    match item.state {
                        SourceEntryState::Untried => {
                            let src_for_click = item.source;
                            let on_query_row = Rc::clone(&on_query);
                            list = list.child(
                                speaker_menu_row(
                                    ElementId::Name(format!("{id_prefix}-src-{row_idx}").into()),
                                    IconName::Play,
                                    item_muted,
                                    source_label,
                                    item_muted,
                                    None,
                                )
                                .cursor_pointer()
                                .opacity(0.55)
                                .hover(move |s| s.bg(item_hover).opacity(0.95))
                                .on_click(move |_, window, cx| {
                                    on_query_row(src_for_click.clone(), window, cx);
                                }),
                            );
                            row_idx += 1;
                        }
                        SourceEntryState::Loading => {
                            list = list.child(speaker_menu_row(
                                ElementId::Name(format!("{id_prefix}-src-{row_idx}").into()),
                                IconName::LoaderCircle,
                                item_muted,
                                source_label,
                                item_muted,
                                None,
                            ));
                            row_idx += 1;
                        }
                        SourceEntryState::Resolved { entries, error } => {
                            if entries.is_empty() || error.is_some() {
                                list = list.child(speaker_menu_row(
                                    ElementId::Name(format!("{id_prefix}-src-{row_idx}").into()),
                                    IconName::Close,
                                    item_danger,
                                    source_label,
                                    item_muted,
                                    None,
                                ));
                                row_idx += 1;
                                continue;
                            }

                            let multi = entries.len() > 1;
                            for (i, candidate) in entries.into_iter().enumerate() {
                                let is_selected =
                                    selected_url.as_deref() == Some(candidate.url.as_str());
                                let label = format_candidate_label(
                                    source_label,
                                    i,
                                    multi,
                                    candidate.name.as_deref(),
                                );
                                let (icon, icon_color, text_color) = if is_selected {
                                    (IconName::Check, item_success, item_fg)
                                } else {
                                    (IconName::Play, item_muted, item_fg)
                                };
                                let on_select_row = Rc::clone(&on_select);
                                list = list.child(
                                    speaker_menu_row(
                                        ElementId::Name(
                                            format!("{id_prefix}-src-{row_idx}").into(),
                                        ),
                                        icon,
                                        icon_color,
                                        label,
                                        text_color,
                                        Some(item_hover),
                                    )
                                    .on_click(move |_, window, cx| {
                                        on_select_row(candidate.clone(), window, cx);
                                    }),
                                );
                                row_idx += 1;
                            }
                        }
                    }
                }
                list.into_any_element()
            }
        }
    };

    div()
        .on_mouse_down(MouseButton::Left, |_, _, cx| {
            cx.stop_propagation();
        })
        .child(body)
        .into_any_element()
}

#[cfg(test)]
mod tests {
    use super::{TermAudioSourcesState, format_candidate_label};
    use crate::term_audio::{SourceEntryState, SourceMenuItem};
    use yomichan_rs::audio::{AudioSource, ResolvedAudio};

    #[test]
    fn format_candidate_label_covers_single_multi_named_and_unnamed() {
        assert_eq!(
            format_candidate_label("Wiktionary", 0, false, None),
            "Wiktionary"
        );
        assert_eq!(
            format_candidate_label("Wiktionary", 0, false, Some("Berlin")),
            "Wiktionary: Berlin"
        );
        assert_eq!(
            format_candidate_label("Lingua Libre", 0, true, None),
            "Lingua Libre 1"
        );
        assert_eq!(
            format_candidate_label("Lingua Libre", 1, true, Some("Speaker B")),
            "Lingua Libre 2: Speaker B"
        );
    }

    #[test]
    fn set_source_state_updates_only_target_slot() {
        let mut state = TermAudioSourcesState::Loaded(vec![
            SourceMenuItem {
                source: AudioSource::LanguagePod101,
                state: SourceEntryState::Untried,
            },
            SourceMenuItem {
                source: AudioSource::Wiktionary,
                state: SourceEntryState::Untried,
            },
        ]);

        state.set_source_state(&AudioSource::Wiktionary, SourceEntryState::Loading);
        match &state {
            TermAudioSourcesState::Loaded(items) => {
                assert_eq!(items[0].state, SourceEntryState::Untried);
                assert_eq!(items[1].state, SourceEntryState::Loading);
            }
            _ => panic!("expected Loaded"),
        }

        let resolved = SourceEntryState::Resolved {
            entries: vec![ResolvedAudio {
                url: "https://example.com/a.ogg".to_string(),
                name: None,
                source: AudioSource::Wiktionary,
                extra: Default::default(),
            }],
            error: None,
        };
        state.set_source_state(&AudioSource::Wiktionary, resolved.clone());
        match &state {
            TermAudioSourcesState::Loaded(items) => {
                assert_eq!(items[0].state, SourceEntryState::Untried);
                assert_eq!(items[1].state, resolved);
            }
            _ => panic!("expected Loaded"),
        }
    }
}
