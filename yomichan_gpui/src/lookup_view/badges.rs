use gpui_kit::{
    ParentElement, SharedString,
    component::{ColorName, Sizable, tag::Tag},
};

/// Theme-aware badge for the active dictionary language.
pub fn language_tag(lang: &str) -> Tag {
    Tag::color(ColorName::Blue)
        .small()
        .child(SharedString::from(lang.to_string()))
}

/// Muted count badge (entries, terms, etc.).
pub fn count_tag(text: impl Into<SharedString>) -> Tag {
    Tag::secondary().small().child(text.into())
}

/// Source dictionary badge.
pub fn dictionary_tag(name: &str) -> Tag {
    Tag::color(ColorName::Indigo)
        .small()
        .child(SharedString::from(name.to_string()))
}

/// Deinflection rule chain badge.
pub fn inflection_tag(chain: &str) -> Tag {
    Tag::color(ColorName::Rose)
        .small()
        .child(SharedString::from(chain.to_string()))
}

/// Clickable outline toggle badge for expanding/collapsing overflow inflection chains.
pub fn inflection_toggle_tag(label: &str) -> Tag {
    Tag::color(ColorName::Rose)
        .outline()
        .small()
        .child(SharedString::from(label.to_string()))
}

/// Pitch accent downstep badge.
pub fn pitch_tag(position: u8) -> Tag {
    Tag::color(ColorName::Violet)
        .small()
        .child(SharedString::from(format!("[{position}]")))
}

/// Theme-driven color-coded frequency badge (semantic `ColorName`, no hardcoded hex).
pub fn frequency_tag(dict_alias: &str, rank: i128, display: Option<&str>) -> Tag {
    let label = display
        .map(ToOwned::to_owned)
        .unwrap_or_else(|| rank.to_string());
    let text = if dict_alias.is_empty() {
        label
    } else {
        format!("{dict_alias}: {label}")
    };

    let tag = match rank {
        1..=1500 => Tag::color(ColorName::Emerald),
        1501..=5000 => Tag::color(ColorName::Teal),
        5001..=15000 => Tag::color(ColorName::Blue),
        15001..=30000 => Tag::color(ColorName::Amber),
        r if r > 30000 => Tag::color(ColorName::Orange),
        _ => Tag::secondary(),
    };

    tag.small().child(SharedString::from(text))
}
