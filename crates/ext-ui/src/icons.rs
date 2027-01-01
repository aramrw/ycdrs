use gpui_kit::assets::IconName;

/// Resolves a declarative icon name (from an extension manifest or `UiActionDescriptor`)
/// into a bundled `gpui_kit::assets::IconName`.
pub fn resolve_icon_name(name: Option<&str>) -> Option<IconName> {
    let raw = name?.trim().to_ascii_lowercase();
    match raw.as_str() {
        "languages" | "translate" => Some(IconName::Languages),
        "sparkles" | "ai" => Some(IconName::Sparkles),
        "bot" => Some(IconName::Bot),
        "globe" | "web" => Some(IconName::Globe),
        "message-square" | "message_square" | "chat" | "explain" => Some(IconName::MessageSquare),
        "settings" | "gear" | "config" => Some(IconName::Settings),
        "sliders" | "sliders_horizontal" | "sliders-horizontal" => Some(IconName::SlidersHorizontal),
        "play" | "open" | "launch" => Some(IconName::Play),
        "folder" | "folder_open" | "folder-open" => Some(IconName::FolderOpen),
        "external" | "external_link" | "external-link" => Some(IconName::ExternalLink),
        "layers" => Some(IconName::Layers),
        "search" => Some(IconName::Search),
        "book" | "book_open" | "book-open" => Some(IconName::BookOpen),
        "plus" => Some(IconName::Plus),
        "copy" => Some(IconName::Copy),
        "pin" => Some(IconName::Pin),
        "trash" => Some(IconName::Trash),
        "refresh" | "refresh-cw" | "refresh_cw" => Some(IconName::RefreshCw),
        _ => None,
    }
}
