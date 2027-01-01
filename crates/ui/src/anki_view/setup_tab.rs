use gpui_kit::{
    AnyElement, Context, InteractiveElement, IntoElement, ParentElement, SharedString, Styled,
    assets::IconName,
    component::{
        ActiveTheme, Icon, Sizable,
        button::{Button, ButtonVariants as _},
        h_flex,
        input::Input,
        menu::{DropdownMenu as _, PopupMenuItem},
        switch::Switch,
        v_flex,
    },
    div, px,
};
use yomichan_rs::settings::core::AnkiField;

use super::{AnkiView, connection_indicator};

pub const ALL_ANKI_FIELDS: [AnkiField; 9] = [
    AnkiField::Term,
    AnkiField::Reading,
    AnkiField::Sentence,
    AnkiField::Definition,
    AnkiField::TermAudio,
    AnkiField::SentenceAudio,
    AnkiField::Image,
    AnkiField::Frequency,
    AnkiField::Deinflections,
];

pub fn anki_field_label(field: Option<AnkiField>) -> &'static str {
    match field {
        None => "Unmapped",
        Some(AnkiField::Term) => "Term",
        Some(AnkiField::Reading) => "Reading",
        Some(AnkiField::Sentence) => "Sentence",
        Some(AnkiField::Definition) => "Definition",
        Some(AnkiField::TermAudio) => "Term Audio",
        Some(AnkiField::SentenceAudio) => "Sentence Audio",
        Some(AnkiField::Image) => "Image",
        Some(AnkiField::Frequency) => "Frequency",
        Some(AnkiField::Deinflections) => "Deinflections",
    }
}

/// Returns the list of [`AnkiField`] choices that are not already assigned to another
/// slot `j != slot_idx` (while keeping `mappings[slot_idx]` available if assigned).
pub fn available_fields_for_slot(
    mappings: &[Option<AnkiField>],
    slot_idx: usize,
) -> Vec<AnkiField> {
    ALL_ANKI_FIELDS
        .iter()
        .copied()
        .filter(|&candidate| {
            let candidate_label = anki_field_label(Some(candidate));
            !mappings.iter().enumerate().any(|(j, existing)| {
                j != slot_idx
                    && existing
                        .map(|f| anki_field_label(Some(f)) == candidate_label)
                        .unwrap_or(false)
            })
        })
        .collect()
}

/// Renders the AnkiConnect Setup sub-tab: port input, Deck/Model dropdowns,
/// compact 2-column mutually-exclusive field mapping grid, and right-aligned Save button.
pub fn render_setup_tab(view: &AnkiView, cx: &mut Context<AnkiView>) -> AnyElement {
    let fg = cx.theme().foreground;
    let muted = cx.theme().muted_foreground;
    let border = cx.theme().border;
    let secondary = cx.theme().secondary;

    let mut col = v_flex().w_full().gap_3().pr_3();

    // Connection bar
    col = col.child(
        h_flex()
            .w_full()
            .items_center()
            .justify_between()
            .gap_2()
            .p_2p5()
            .rounded_lg()
            .border_1()
            .border_color(border)
            .bg(secondary)
            .child(
                h_flex()
                    .items_center()
                    .gap_2()
                    .child(div().text_sm().text_color(fg).child("AnkiConnect Port:"))
                    .child(div().w(px(110.0)).child(Input::new(&view.port_input)))
                    .child(
                        Button::new("connect-anki")
                            .primary()
                            .small()
                            .label(if view.busy {
                                "Connecting…"
                            } else {
                                "Connect & Refresh"
                            })
                            .on_click(cx.listener(|this, _, window, cx| {
                                this.connect_and_refresh_anki(false, window, cx);
                            })),
                    ),
            )
            .child(connection_indicator(view.connection_state, cx)),
    );

    // Side-by-side Deck and Note Model dropdowns
    let selected_deck_label = view
        .selected_deck
        .and_then(|i| view.deck_names.get(i))
        .cloned()
        .unwrap_or_else(|| "Select Deck…".to_string());
    let deck_names = view.deck_names.clone();
    let selected_deck = view.selected_deck;
    let deck_entity = cx.entity().clone();

    let deck_dropdown = Button::new("anki-deck-select")
        .outline()
        .small()
        .icon(Icon::new(IconName::ChevronDown))
        .label(selected_deck_label)
        .dropdown_menu(move |mut menu, _, _| {
            for (idx, name) in deck_names.iter().enumerate() {
                let entity = deck_entity.clone();
                menu = menu.item(
                    PopupMenuItem::new(name.clone())
                        .checked(selected_deck == Some(idx))
                        .on_click(move |_, _, cx| {
                            entity.update(cx, |this, cx| {
                                this.set_selected_deck(idx, cx);
                            });
                        }),
                );
            }
            menu
        });

    let selected_model_label = view
        .selected_model
        .and_then(|i| view.model_names.get(i))
        .cloned()
        .unwrap_or_else(|| "Select Note Model…".to_string());
    let model_names = view.model_names.clone();
    let selected_model = view.selected_model;
    let model_entity = cx.entity().clone();

    let model_dropdown = Button::new("anki-model-select")
        .outline()
        .small()
        .icon(Icon::new(IconName::ChevronDown))
        .label(selected_model_label)
        .dropdown_menu(move |mut menu, _, _| {
            for (idx, name) in model_names.iter().enumerate() {
                let entity = model_entity.clone();
                menu = menu.item(
                    PopupMenuItem::new(name.clone())
                        .checked(selected_model == Some(idx))
                        .on_click(move |_, _, cx| {
                            entity.update(cx, |this, cx| {
                                this.select_model(idx, cx);
                            });
                        }),
                );
            }
            menu
        });

    col = col.child(
        h_flex()
            .w_full()
            .gap_3()
            .child(
                v_flex()
                    .flex_1()
                    .gap_1()
                    .child(
                        div()
                            .text_xs()
                            .font_weight(gpui_kit::FontWeight::SEMIBOLD)
                            .text_color(muted)
                            .child("DECK"),
                    )
                    .child(deck_dropdown),
            )
            .child(
                v_flex()
                    .flex_1()
                    .gap_1()
                    .child(
                        div()
                            .text_xs()
                            .font_weight(gpui_kit::FontWeight::SEMIBOLD)
                            .text_color(muted)
                            .child("NOTE MODEL"),
                    )
                    .child(model_dropdown),
            ),
    );

    if !view.model_fields.is_empty() {
        let mut grid = v_flex().w_full().gap_2();
        let all_mappings = view.field_mappings.clone();

        for row_pair in view.model_fields.iter().enumerate().collect::<Vec<_>>().chunks(2) {
            let mut row = h_flex().w_full().gap_2();
            for &(idx, field_name) in row_pair {
                let current_mapping = all_mappings.get(idx).copied().flatten();
                let available = available_fields_for_slot(&all_mappings, idx);
                let map_entity = cx.entity().clone();

                let trigger_label = anki_field_label(current_mapping);
                let mut trigger = Button::new(("map-field-btn", idx))
                    .xsmall()
                    .icon(Icon::new(IconName::ChevronDown))
                    .label(trigger_label);
                trigger = if current_mapping.is_some() {
                    trigger.primary()
                } else {
                    trigger.outline()
                };

                let dropdown = trigger.dropdown_menu(move |mut menu, _, _| {
                    let clear_entity = map_entity.clone();
                    menu = menu.item(
                        PopupMenuItem::new("Unmapped")
                            .checked(current_mapping.is_none())
                            .on_click(move |_, _, cx| {
                                clear_entity.update(cx, |this, cx| {
                                    this.set_field_mapping(idx, None, cx);
                                });
                            }),
                    );
                    menu = menu.separator();
                    for candidate in &available {
                        let c = *candidate;
                        let is_checked = current_mapping
                            .map(|m| anki_field_label(Some(m)) == anki_field_label(Some(c)))
                            .unwrap_or(false);
                        let item_entity = map_entity.clone();
                        menu = menu.item(
                            PopupMenuItem::new(anki_field_label(Some(c)))
                                .checked(is_checked)
                                .on_click(move |_, _, cx| {
                                    item_entity.update(cx, |this, cx| {
                                        this.set_field_mapping(idx, Some(c), cx);
                                    });
                                }),
                        );
                    }
                    menu
                });

                row = row.child(
                    h_flex()
                        .flex_1()
                        .min_w(px(0.0))
                        .items_center()
                        .justify_between()
                        .gap_2()
                        .px_2p5()
                        .py_1p5()
                        .rounded_md()
                        .border_1()
                        .border_color(border)
                        .bg(secondary)
                        .child(
                            div()
                                .text_xs()
                                .text_color(fg)
                                .truncate()
                                .child(SharedString::from(field_name.clone())),
                        )
                        .child(dropdown),
                );
            }

            if row_pair.len() == 1 {
                row = row.child(div().flex_1());
            }
            grid = grid.child(row);
        }

        col = col
            .child(
                v_flex()
                    .gap_1p5()
                    .child(
                        div()
                            .text_xs()
                            .font_weight(gpui_kit::FontWeight::SEMIBOLD)
                            .text_color(muted)
                            .child("FIELD MAPPINGS"),
                    )
                    .child(grid),
            )
            .child(
                h_flex().w_full().justify_end().pt_1().child(
                    Button::new("save-anki-mappings")
                        .primary()
                        .small()
                        .icon(Icon::new(IconName::Check))
                        .label("Save Anki Settings")
                        .on_click(cx.listener(|this, _, window, cx| {
                            this.save_anki_mappings(window, cx);
                        })),
                ),
            );
    }

    col = col.child(
        h_flex()
            .w_full()
            .items_center()
            .justify_between()
            .gap_3()
            .p_2p5()
            .rounded_lg()
            .border_1()
            .border_color(border)
            .bg(secondary)
            .child(
                v_flex()
                    .flex_1()
                    .gap_0p5()
                    .child(
                        div()
                            .text_sm()
                            .text_color(fg)
                            .child("Check duplicates on open"),
                    )
                    .child(
                        div()
                            .text_xs()
                            .text_color(muted)
                            .child(
                                "Automatically check queued drafts against Anki when opening the Drafts tab. Clicking a saved note always checks.",
                            ),
                    ),
            )
            .child(
                Switch::new("anki-check-dups-on-open")
                    .checked(view.check_duplicates_on_open())
                    .small()
                    .on_click(cx.listener(|this, next: &bool, _, cx| {
                        this.set_check_duplicates_on_open(*next, cx);
                    })),
            ),
    );

    col.into_any_element()
}

#[cfg(test)]
mod tests {
    use yomichan_rs::settings::core::AnkiField;

    use super::{anki_field_label, available_fields_for_slot};

    #[test]
    fn excludes_fields_already_assigned_elsewhere() {
        let mappings = vec![
            Some(AnkiField::Term),
            Some(AnkiField::Reading),
            None,
        ];

        let slot0 = available_fields_for_slot(&mappings, 0);
        assert!(slot0.iter().any(|f| anki_field_label(Some(*f)) == "Term"));
        assert!(!slot0.iter().any(|f| anki_field_label(Some(*f)) == "Reading"));

        let slot2 = available_fields_for_slot(&mappings, 2);
        assert!(!slot2.iter().any(|f| anki_field_label(Some(*f)) == "Term"));
        assert!(!slot2.iter().any(|f| anki_field_label(Some(*f)) == "Reading"));
        assert!(slot2.iter().any(|f| anki_field_label(Some(*f)) == "Sentence"));
    }
}
