use std::sync::Arc;

use gpui_kit::{Global, assets::IconName};
use parking_lot::Mutex;
use yomichan_ipc::{
    ExtensionActionRequest, ExtensionActionResponse, ExtensionPopupState, UiActionContext,
    UiActionDescriptor, send_extension_action,
};
use yomichan_rs::TermDictionaryEntry;

use crate::FastHashMap;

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

/// Builds a concise one-line headword + inflection hint from a resolved dictionary entry.
pub fn format_definition_hint(entry: &TermDictionaryEntry) -> Option<String> {
    let term = entry
        .headwords
        .first()
        .map(|h| h.term.trim())
        .filter(|s| !s.is_empty())?;

    let chain = entry
        .inflection_rule_chain_candidates
        .iter()
        .find(|cand| !cand.inflection_rules.is_empty())
        .map(|cand| {
            cand.inflection_rules
                .iter()
                .map(|r| r.name.as_str())
                .collect::<Vec<_>>()
                .join(" → ")
        });

    match chain {
        Some(c) if !c.is_empty() => Some(format!("{term} ({c})")),
        _ => Some(term.to_string()),
    }
}

#[derive(Default)]
struct UiActionRegistry {
    by_extension: FastHashMap<String, Vec<UiActionDescriptor>>,
    version: u64,
}

/// Global registry of dynamic UI slot actions registered by external extensions over `yomichan_ipc`.
#[derive(Clone, Default)]
pub struct SharedUiActionRegistry(Arc<Mutex<UiActionRegistry>>);

impl Global for SharedUiActionRegistry {}

impl SharedUiActionRegistry {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn version(&self) -> u64 {
        self.0.lock().version
    }

    pub fn register(&self, extension_id: String, actions: Vec<UiActionDescriptor>) {
        let mut guard = self.0.lock();
        if actions.is_empty() {
            guard.by_extension.remove(&extension_id);
        } else {
            guard.by_extension.insert(extension_id, actions);
        }
        guard.version = guard.version.wrapping_add(1);
    }

    pub fn unregister(&self, extension_id: &str) {
        let mut guard = self.0.lock();
        if guard.by_extension.remove(extension_id).is_some() {
            guard.version = guard.version.wrapping_add(1);
        }
    }

    pub fn list(&self, slot: Option<&str>) -> Vec<UiActionDescriptor> {
        let guard = self.0.lock();
        let mut out: Vec<UiActionDescriptor> = guard
            .by_extension
            .values()
            .flatten()
            .filter(|a| slot.is_none_or(|s| a.slots.iter().any(|item| item == s)))
            .cloned()
            .collect();
        out.sort_by(|a, b| a.order.cmp(&b.order).then_with(|| a.id.cmp(&b.id)));
        out
    }

    pub fn all_endpoints(&self) -> Vec<String> {
        let guard = self.0.lock();
        let mut endpoints: Vec<String> = Vec::new();
        for action in guard.by_extension.values().flatten() {
            if !endpoints.contains(&action.endpoint) {
                endpoints.push(action.endpoint.clone());
            }
        }
        endpoints
    }

    fn prune_endpoint(&self, endpoint: &str) {
        let mut guard = self.0.lock();
        let mut removed = false;
        guard.by_extension.retain(|_, list| {
            let before = list.len();
            list.retain(|a| a.endpoint != endpoint);
            if list.len() != before {
                removed = true;
            }
            !list.is_empty()
        });
        if removed {
            guard.version = guard.version.wrapping_add(1);
        }
    }

    pub fn invoke(&self, context: UiActionContext) -> Result<(), String> {
        let endpoint = {
            let guard = self.0.lock();
            guard
                .by_extension
                .values()
                .flatten()
                .find(|a| a.id == context.action_id)
                .map(|a| a.endpoint.clone())
        };

        let Some(endpoint) = endpoint else {
            return Err(format!("UI action '{}' is not registered.", context.action_id));
        };

        match send_extension_action(&endpoint, &ExtensionActionRequest::Invoke { context }) {
            Ok(
                ExtensionActionResponse::Ok
                | ExtensionActionResponse::Pong
                | ExtensionActionResponse::PopupVisibility { .. }
                | ExtensionActionResponse::PopupState { .. }
                | ExtensionActionResponse::PopupUpdated { .. },
            ) => Ok(()),
            Ok(ExtensionActionResponse::Error { message }) => Err(message),
            Err(err) => {
                self.prune_endpoint(&endpoint);
                Err(format!(
                    "Extension endpoint '{endpoint}' unreachable (pruned): {err}"
                ))
            }
        }
    }

    pub fn broadcast_hide_popup(&self, force: bool) {
        let endpoints = self.all_endpoints();
        if endpoints.is_empty() {
            return;
        }
        let registry = self.clone();
        std::thread::spawn(move || {
            for endpoint in endpoints {
                if send_extension_action(&endpoint, &ExtensionActionRequest::HidePopup { force })
                    .is_err()
                {
                    registry.prune_endpoint(&endpoint);
                }
            }
        });
    }

    pub fn broadcast_profile_changed(&self, profile: String, language: String) {
        let endpoints = self.all_endpoints();
        if endpoints.is_empty() {
            return;
        }
        let registry = self.clone();
        std::thread::spawn(move || {
            for endpoint in endpoints {
                if send_extension_action(
                    &endpoint,
                    &ExtensionActionRequest::ProfileChanged {
                        profile: profile.clone(),
                        language: language.clone(),
                    },
                )
                .is_err()
                {
                    registry.prune_endpoint(&endpoint);
                }
            }
        });
    }

    pub fn set_popups_suspended(&self, suspended: bool) -> bool {
        let endpoints = self.all_endpoints();
        let mut any_active = false;
        for endpoint in endpoints {
            match send_extension_action(
                &endpoint,
                &ExtensionActionRequest::SetPopupSuspended { suspended },
            ) {
                Ok(ExtensionActionResponse::PopupVisibility { active }) => {
                    if active {
                        any_active = true;
                    }
                }
                Ok(_) => {}
                Err(_) => {
                    self.prune_endpoint(&endpoint);
                }
            }
        }
        any_active
    }

    pub fn extension_popup_state(&self) -> ExtensionPopupState {
        let endpoints = self.all_endpoints();
        let mut state = ExtensionPopupState::default();
        for endpoint in endpoints {
            match send_extension_action(&endpoint, &ExtensionActionRequest::GetPopupState) {
                Ok(ExtensionActionResponse::PopupState {
                    open,
                    pinned,
                    active,
                }) => {
                    state.open |= open;
                    state.pinned |= pinned;
                    state.active |= active;
                }
                Ok(_) => {}
                Err(_) => {
                    self.prune_endpoint(&endpoint);
                }
            }
        }
        state
    }

    pub fn append_pinned_popup_text(&self, text: String) -> bool {
        if text.trim().is_empty() {
            return false;
        }
        let endpoints = self.all_endpoints();
        let mut any_updated = false;
        for endpoint in endpoints {
            match send_extension_action(
                &endpoint,
                &ExtensionActionRequest::AppendPopupText { text: text.clone() },
            ) {
                Ok(ExtensionActionResponse::PopupUpdated { updated: true }) => {
                    any_updated = true;
                }
                Ok(_) => {}
                Err(_) => {
                    self.prune_endpoint(&endpoint);
                }
            }
        }
        any_updated
    }

    pub fn broadcast_shutdown(&self) {
        let endpoints = self.all_endpoints();
        for endpoint in endpoints {
            let _ = send_extension_action(&endpoint, &ExtensionActionRequest::Shutdown);
        }
    }
}

#[cfg(test)]
mod tests {
    use std::sync::{Arc, Mutex};

    use yomichan_ipc::{
        ExtensionActionRequest, ExtensionActionResponse, ExtensionActionServer,
        ExtensionPopupState, SLOT_POPUP_HEADER, SLOT_SEARCH_HEADER, UiActionContext,
        UiActionDescriptor,
    };

    use super::{SharedUiActionRegistry, resolve_icon_name};

    #[test]
    fn resolves_known_icon_names() {
        assert!(resolve_icon_name(Some("languages")).is_some());
        assert!(resolve_icon_name(Some("sparkles")).is_some());
        assert!(resolve_icon_name(Some("message-square")).is_some());
        assert!(resolve_icon_name(Some("unknown-icon-xyz")).is_none());
    }

    #[test]
    fn register_list_sort_and_unregister_actions() {
        let reg = SharedUiActionRegistry::new();
        reg.register(
            "ext-a".to_string(),
            vec![
                UiActionDescriptor {
                    id: "z-second".to_string(),
                    extension_id: "ext-a".to_string(),
                    label: None,
                    icon: Some("sparkles".to_string()),
                    tooltip: None,
                    slots: vec![SLOT_SEARCH_HEADER.to_string()],
                    endpoint: "127.0.0.1:1".to_string(),
                    order: 10,
                },
                UiActionDescriptor {
                    id: "a-first".to_string(),
                    extension_id: "ext-a".to_string(),
                    label: None,
                    icon: Some("languages".to_string()),
                    tooltip: None,
                    slots: vec![SLOT_SEARCH_HEADER.to_string(), SLOT_POPUP_HEADER.to_string()],
                    endpoint: "127.0.0.1:1".to_string(),
                    order: 0,
                },
            ],
        );

        let search = reg.list(Some(SLOT_SEARCH_HEADER));
        assert_eq!(search.len(), 2);
        assert_eq!(search[0].id, "a-first");
        assert_eq!(search[1].id, "z-second");

        let popup = reg.list(Some(SLOT_POPUP_HEADER));
        assert_eq!(popup.len(), 1);
        assert_eq!(popup[0].id, "a-first");

        // Invoking unreachable endpoint prunes all actions for that endpoint.
        let res = reg.invoke(UiActionContext {
            action_id: "a-first".to_string(),
            slot: SLOT_SEARCH_HEADER.to_string(),
            text: "hola".to_string(),
            target: None,
            source_lang: None,
            profile: None,
            definition_hint: None,
            anchor: None,
            auto_pin: false,
            surrounding_context: None,
        });
        assert!(res.is_err());
        assert!(reg.list(None).is_empty());

        reg.register(
            "ext-b".to_string(),
            vec![UiActionDescriptor {
                id: "b".to_string(),
                extension_id: "ext-b".to_string(),
                label: Some("B".to_string()),
                icon: None,
                tooltip: None,
                slots: vec![SLOT_SEARCH_HEADER.to_string()],
                endpoint: "127.0.0.1:2".to_string(),
                order: 0,
            }],
        );
        assert_eq!(reg.list(None).len(), 1);
        reg.unregister("ext-b");
        assert!(reg.list(None).is_empty());
    }

    #[test]
    fn queries_popup_state_and_appends_text() {
        let appended: Arc<Mutex<Vec<String>>> = Arc::new(Mutex::new(Vec::new()));
        let appended_srv = appended.clone();
        let ext_srv = ExtensionActionServer::start(
            "127.0.0.1:0",
            Arc::new(move |req| match req {
                ExtensionActionRequest::GetPopupState => ExtensionActionResponse::PopupState {
                    open: true,
                    pinned: true,
                    active: false,
                },
                ExtensionActionRequest::AppendPopupText { text } => {
                    appended_srv.lock().unwrap().push(text);
                    ExtensionActionResponse::PopupUpdated { updated: true }
                }
                _ => ExtensionActionResponse::Ok,
            }),
        )
        .expect("start mock extension server");

        let legacy_srv = ExtensionActionServer::start(
            "127.0.0.1:0",
            Arc::new(|_| ExtensionActionResponse::Ok),
        )
        .expect("start legacy mock extension server");

        let reg = SharedUiActionRegistry::new();
        reg.register(
            "ext-ollama".to_string(),
            vec![UiActionDescriptor {
                id: "ollama.open".to_string(),
                extension_id: "ext-ollama".to_string(),
                label: None,
                icon: None,
                tooltip: None,
                slots: vec![SLOT_SEARCH_HEADER.to_string()],
                endpoint: ext_srv.local_addr().to_string(),
                order: 0,
            }],
        );
        reg.register(
            "ext-legacy".to_string(),
            vec![UiActionDescriptor {
                id: "legacy.open".to_string(),
                extension_id: "ext-legacy".to_string(),
                label: None,
                icon: None,
                tooltip: None,
                slots: vec![SLOT_SEARCH_HEADER.to_string()],
                endpoint: legacy_srv.local_addr().to_string(),
                order: 1,
            }],
        );

        assert_eq!(
            reg.extension_popup_state(),
            ExtensionPopupState {
                open: true,
                pinned: true,
                active: false,
            }
        );
        assert!(!reg.append_pinned_popup_text("   ".to_string()));
        assert!(reg.append_pinned_popup_text("dass es stimmt.".to_string()));
        assert_eq!(*appended.lock().unwrap(), vec!["dass es stimmt.".to_string()]);
    }
}
