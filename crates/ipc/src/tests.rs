use std::io::{BufRead, BufReader, Write};
use std::net::TcpStream;
use std::sync::Arc;

use serde_json::json;
use yomichanrs_models::TermDictionaryEntry;

use super::{
    AnkiNoteMatch, CardUpdated, DraftNotePayload, ExtensionActionRequest, ExtensionActionResponse,
    ExtensionActionServer, ExtensionPopupState, HoverMatch, IpcClient, IpcRequest, IpcResponse,
    IpcServer, PopupAnchor, SLOT_SEARCH_HEADER, SLOT_SENTENCE_TOOLBAR, UiActionContext,
    UiActionDescriptor, UpdateLastCardTarget, compute_popup_origin, compute_popup_origin_below,
    send_extension_action,
};

#[test]
fn tcp_ipc_roundtrip_and_invalid_json() {
    let sample_entry: TermDictionaryEntry = serde_json::from_value(json!({
        "entry_type": "term",
        "is_primary": true,
        "text_processor_rule_chain_candidates": [],
        "inflection_rule_chain_candidates": [],
        "score": 123,
        "frequency_order": 456,
        "dictionary_alias": "TestDict",
        "dictionary_index": 0,
        "source_term_exact_match_count": 1,
        "match_primary_reading": true,
        "max_original_text_length": 7,
        "headwords": [{
            "index": 0,
            "term": "schaffen",
            "reading": "",
            "sources": [],
            "tags": [],
            "word_classes": []
        }],
        "definitions": [],
        "pronunciations": [],
        "frequencies": []
    }))
    .expect("sample TermDictionaryEntry");
    let expected_entry = sample_entry.clone();

    let handler = Arc::new(move |req: IpcRequest| match req {
        IpcRequest::Ping => IpcResponse::Pong,
        IpcRequest::GetStatus => IpcResponse::Status {
            language: "ja".to_string(),
            profile: "Default".to_string(),
            dictionary_count: 2,
            pending_drafts: 1,
        },
        IpcRequest::QueueAnkiDraft { draft } => {
            assert_eq!(draft.term, "食べる");
            IpcResponse::DraftQueued { id: 42 }
        }
        IpcRequest::UpdateLastCard {
            sentence,
            tags,
            target,
            ..
        } => {
            assert_eq!(sentence.as_deref(), Some("新しい文"));
            assert_eq!(tags, vec!["mpv".to_string()]);
            match target {
                UpdateLastCardTarget::Auto | UpdateLastCardTarget::SavedNote => {
                    IpcResponse::CardUpdated {
                        target: "draft".to_string(),
                        id: 42,
                        term: "食べる".to_string(),
                    }
                }
                UpdateLastCardTarget::Anki => IpcResponse::CardUpdated {
                    target: "anki".to_string(),
                    id: 99,
                    term: String::new(),
                },
            }
        }
        IpcRequest::OpenSearch { .. } | IpcRequest::HidePopup { .. } => IpcResponse::Ok,
        IpcRequest::SetPopupSuspended { suspended } => {
            IpcResponse::PopupVisibility { active: !suspended }
        }
        IpcRequest::ShowPopup { byte_offset, .. } => IpcResponse::HoverMatch {
            start_byte: byte_offset.unwrap_or(0),
            matched_text: "finden".to_string(),
            matched_byte_len: 6,
        },
        IpcRequest::Lookup { text, .. } => IpcResponse::LookupResult {
            query: text,
            matched_text: "schaffen".to_string(),
            matched_byte_len: 8,
            entries: vec![sample_entry.clone()],
        },
        IpcRequest::HoverSearch { byte_offset, .. } => IpcResponse::HoverMatch {
            start_byte: byte_offset,
            matched_text: "finden".to_string(),
            matched_byte_len: 6,
        },
        IpcRequest::RegisterUiActions { .. }
        | IpcRequest::UnregisterUiActions { .. }
        | IpcRequest::InvokeUiAction { .. } => IpcResponse::Ok,
        IpcRequest::ListUiActions { .. } => IpcResponse::UiActions {
            actions: Vec::new(),
        },
        IpcRequest::GetExtensionPopupState => IpcResponse::ExtensionPopupState {
            open: true,
            pinned: true,
            active: false,
        },
        IpcRequest::GetSelectedEntry => IpcResponse::SelectedEntry { selection: None },
        IpcRequest::AppendPinnedPopupText { text } => {
            assert_eq!(text, "und dann ging er.");
            IpcResponse::PopupUpdated { updated: true }
        }
        IpcRequest::FindAnkiNotes { .. } => IpcResponse::AnkiNotesFound {
            notes: Vec::new(),
        },
        IpcRequest::OverwriteAnkiNote { note_id, draft } => IpcResponse::CardUpdated {
            target: "anki".to_string(),
            id: note_id,
            term: draft.term,
        },
        IpcRequest::RecordStatEvent {
            extension_id,
            event_type,
            subject,
            ..
        } => {
            assert!(!extension_id.is_empty());
            assert!(!event_type.is_empty());
            assert_eq!(subject.as_deref(), Some("Episode 01"));
            IpcResponse::Ok
        }
    });

    let server = IpcServer::start("127.0.0.1:0", handler).expect("bind localhost:0");
    let client = IpcClient::new(server.local_addr().to_string());

    client.ping().expect("ping succeeds");

    match client.get_status().expect("status") {
        IpcResponse::Status {
            language,
            dictionary_count,
            pending_drafts,
            ..
        } => {
            assert_eq!(language, "ja");
            assert_eq!(dictionary_count, 2);
            assert_eq!(pending_drafts, 1);
        }
        other => panic!("unexpected status response: {other:?}"),
    }

    let draft_id = client
        .queue_anki_draft(DraftNotePayload {
            term: "食べる".to_string(),
            reading: "たべる".to_string(),
            definition: "to eat".to_string(),
            sentence: Some("ご飯を食べる".to_string()),
            audio_path: None,
            image_path: None,
            tags: vec!["ext".to_string()],
            serialized_entry_json: None,
            profile: None,
        })
        .expect("queue draft");
    assert_eq!(draft_id, 42);

    let CardUpdated {
        target: upd_target,
        id: upd_id,
        term: upd_term,
    } = client
        .update_last_card(
            Some("新しい文".to_string()),
            None,
            None,
            vec!["mpv".to_string()],
        )
        .expect("update_last_card");
    assert_eq!(
        (upd_target.as_str(), upd_id, upd_term.as_str()),
        ("draft", 42, "食べる")
    );

    let CardUpdated {
        target: saved_target,
        id: saved_id,
        term: saved_term,
    } = client
        .update_last_card_with_target(
            Some("新しい文".to_string()),
            None,
            None,
            vec!["mpv".to_string()],
            UpdateLastCardTarget::SavedNote,
        )
        .expect("update_last_card_with_target SavedNote");
    assert_eq!(
        (saved_target.as_str(), saved_id, saved_term.as_str()),
        ("draft", 42, "食べる")
    );

    let CardUpdated {
        target: anki_target,
        id: anki_id,
        term: anki_term,
    } = client
        .update_last_card_with_target(
            Some("新しい文".to_string()),
            None,
            None,
            vec!["mpv".to_string()],
            UpdateLastCardTarget::Anki,
        )
        .expect("update_last_card_with_target Anki");
    assert_eq!(
        (anki_target.as_str(), anki_id, anki_term.as_str()),
        ("anki", 99, "")
    );

    client.open_search("食べる").expect("open search");
    client
        .record_stat_event(
            "mpv",
            "watch_seconds",
            Some("Episode 01".to_string()),
            Some("Japanese".to_string()),
            Some(120.5),
            Some(r#"{"title":"ep1"}"#.to_string()),
        )
        .expect("record_stat_event");
    client
        .open_search_background("ご飯")
        .expect("open search background");
    let HoverMatch {
        start_byte: start,
        matched_text: matched,
        matched_byte_len: len,
    } = client
        .hover_search(
            "wir finden ihn",
            4,
            false,
            true,
            Some(PopupAnchor {
                x: 500.0,
                top_y: 800.0,
                bottom_y: 900.0,
            }),
        )
        .expect("hover_search");
    assert_eq!((start, matched.as_str(), len), (4, "finden", 6));

    let HoverMatch {
        start_byte: p_start,
        matched_text: p_matched,
        matched_byte_len: p_len,
    } = client
        .show_popup(
            "wir finden ihn",
            Some(4),
            Some("wir finden ihn".to_string()),
            Some(PopupAnchor {
                x: 500.0,
                top_y: 800.0,
                bottom_y: 900.0,
            }),
        )
        .expect("show_popup");
    assert_eq!((p_start, p_matched.as_str(), p_len), (4, "finden", 6));

    client.hide_popup_if_unpinned().expect("hide unpinned");
    client.hide_popup().expect("hide forced");
    assert!(!client.set_popup_suspended(true).expect("suspend popup"));
    assert!(client.set_popup_suspended(false).expect("restore popup"));
    assert_eq!(
        client
            .get_extension_popup_state()
            .expect("get_extension_popup_state"),
        ExtensionPopupState {
            open: true,
            pinned: true,
            active: false,
        }
    );
    assert!(
        client
            .append_pinned_popup_text("und dann ging er.")
            .expect("append_pinned_popup_text")
    );

    match client.lookup("schaffen", None).expect("lookup") {
        IpcResponse::LookupResult { entries, .. } => {
            assert_eq!(entries, vec![expected_entry]);
        }
        other => panic!("unexpected lookup response: {other:?}"),
    }

    // Malformed JSON should return IpcResponse::Error cleanly.
    let mut raw = TcpStream::connect(server.local_addr()).expect("raw connect");
    raw.write_all(b"{not_valid_json}\n").unwrap();
    raw.flush().unwrap();
    let mut reader = BufReader::new(raw);
    let mut line = String::new();
    reader.read_line(&mut line).unwrap();
    let err_resp: IpcResponse = serde_json::from_str(line.trim()).unwrap();
    assert!(matches!(err_resp, IpcResponse::Error { .. }));
}

#[test]
fn draft_payload_profile_serde_backwards_compat() {
    let legacy_json = json!({
        "term": "Haus",
        "reading": "",
        "definition": "house",
        "sentence": null,
        "audio_path": null,
        "image_path": null,
        "tags": ["ext"],
        "serialized_entry_json": null
    });
    let legacy: DraftNotePayload =
        serde_json::from_value(legacy_json).expect("deserialize legacy payload");
    assert_eq!(legacy.profile, None);

    let scoped_json = json!({
        "term": "Haus",
        "reading": "",
        "definition": "house",
        "sentence": null,
        "audio_path": null,
        "image_path": null,
        "tags": [],
        "serialized_entry_json": null,
        "profile": "German"
    });
    let scoped: DraftNotePayload =
        serde_json::from_value(scoped_json).expect("deserialize scoped payload");
    assert_eq!(scoped.profile.as_deref(), Some("German"));
}

#[test]
fn popup_anchor_accepts_canonical_and_legacy_field_names() {
    let canonical: PopupAnchor = serde_json::from_value(json!({
        "x": 100.0,
        "top_y": 200.0,
        "bottom_y": 240.0
    }))
    .expect("canonical anchor");
    assert_eq!(
        canonical,
        PopupAnchor {
            x: 100.0,
            top_y: 200.0,
            bottom_y: 240.0,
        }
    );

    let legacy: PopupAnchor = serde_json::from_value(json!({
        "word_x": 100.0,
        "bar_top_y": 200.0,
        "bar_bottom_y": 240.0
    }))
    .expect("legacy anchor");
    assert_eq!(legacy, canonical);
}

#[test]
fn computes_popup_origin_for_top_bottom_and_edges() {
    // Bottom bar: opens centered above the hovered word
    let (x, y) = compute_popup_origin(
        Some(PopupAnchor {
            x: 900.0,
            top_y: 900.0,
            bottom_y: 1000.0,
        }),
        680.0,
        380.0,
        0.0,
        0.0,
        1920.0,
        1080.0,
    );
    assert_eq!((x, y), (560.0, 512.0));

    // Top bar: flips below the bar
    let (x_top, y_top) = compute_popup_origin(
        Some(PopupAnchor {
            x: 900.0,
            top_y: 40.0,
            bottom_y: 140.0,
        }),
        680.0,
        380.0,
        0.0,
        0.0,
        1920.0,
        1080.0,
    );
    assert_eq!((x_top, y_top), (560.0, 148.0));

    // Left/right edge clamping
    let (x_left, _) = compute_popup_origin(
        Some(PopupAnchor {
            x: 50.0,
            top_y: 900.0,
            bottom_y: 1000.0,
        }),
        680.0,
        380.0,
        0.0,
        0.0,
        1920.0,
        1080.0,
    );
    assert_eq!(x_left, 12.0);

    let (x_right, _) = compute_popup_origin(
        Some(PopupAnchor {
            x: 1900.0,
            top_y: 900.0,
            bottom_y: 1000.0,
        }),
        680.0,
        380.0,
        0.0,
        0.0,
        1920.0,
        1080.0,
    );
    assert_eq!(x_right, 1920.0 - 680.0 - 12.0);
}

#[test]
fn update_last_card_target_defaults_to_auto_for_legacy_json() {
    let legacy: IpcRequest = serde_json::from_value(json!({
        "type": "update_last_card",
        "sentence": "テスト",
        "tags": ["mpv"]
    }))
    .expect("deserialize legacy update_last_card");
    match legacy {
        IpcRequest::UpdateLastCard { target, .. } => {
            assert_eq!(target, UpdateLastCardTarget::Auto);
        }
        other => panic!("unexpected variant: {other:?}"),
    }
}

#[test]
fn ui_actions_and_extension_action_server_roundtrip() {
    use std::sync::Mutex;

    let captured: Arc<Mutex<Vec<ExtensionActionRequest>>> = Arc::new(Mutex::new(Vec::new()));
    let captured_srv = captured.clone();
    let ext_server = ExtensionActionServer::start(
        "127.0.0.1:0",
        Arc::new(move |req| {
            captured_srv.lock().unwrap().push(req.clone());
            match req {
                ExtensionActionRequest::Ping => ExtensionActionResponse::Pong,
                ExtensionActionRequest::SetPopupSuspended { suspended } => {
                    ExtensionActionResponse::PopupVisibility { active: !suspended }
                }
                ExtensionActionRequest::GetPopupState => ExtensionActionResponse::PopupState {
                    open: true,
                    pinned: true,
                    active: false,
                },
                ExtensionActionRequest::AppendPopupText { .. } => {
                    ExtensionActionResponse::PopupUpdated { updated: true }
                }
                _ => ExtensionActionResponse::Ok,
            }
        }),
    )
    .expect("start extension action server");
    let endpoint = ext_server.local_addr().to_string();

    assert!(matches!(
        send_extension_action(&endpoint, &ExtensionActionRequest::Ping).unwrap(),
        ExtensionActionResponse::Pong
    ));

    let registry: Arc<Mutex<Vec<UiActionDescriptor>>> = Arc::new(Mutex::new(Vec::new()));
    let reg_srv = registry.clone();
    let host = IpcServer::start(
        "127.0.0.1:0",
        Arc::new(move |req| match req {
            IpcRequest::RegisterUiActions { actions, .. } => {
                *reg_srv.lock().unwrap() = actions;
                IpcResponse::Ok
            }
            IpcRequest::UnregisterUiActions { .. } => {
                reg_srv.lock().unwrap().clear();
                IpcResponse::Ok
            }
            IpcRequest::ListUiActions { slot } => {
                let actions = reg_srv
                    .lock()
                    .unwrap()
                    .iter()
                    .filter(|a| slot.as_ref().is_none_or(|s| a.slots.contains(s)))
                    .cloned()
                    .collect();
                IpcResponse::UiActions { actions }
            }
            IpcRequest::InvokeUiAction { context } => {
                match send_extension_action(
                    &endpoint,
                    &ExtensionActionRequest::Invoke { context },
                ) {
                    Ok(ExtensionActionResponse::Ok) => IpcResponse::Ok,
                    Ok(ExtensionActionResponse::Error { message }) => {
                        IpcResponse::Error { message }
                    }
                    Ok(_) => IpcResponse::Ok,
                    Err(err) => IpcResponse::Error {
                        message: err.to_string(),
                    },
                }
            }
            IpcRequest::GetExtensionPopupState => {
                match send_extension_action(&endpoint, &ExtensionActionRequest::GetPopupState) {
                    Ok(ExtensionActionResponse::PopupState {
                        open,
                        pinned,
                        active,
                    }) => IpcResponse::ExtensionPopupState {
                        open,
                        pinned,
                        active,
                    },
                    Ok(_) => IpcResponse::ExtensionPopupState {
                        open: false,
                        pinned: false,
                        active: false,
                    },
                    Err(err) => IpcResponse::Error {
                        message: err.to_string(),
                    },
                }
            }
            IpcRequest::GetSelectedEntry => IpcResponse::SelectedEntry { selection: None },
            IpcRequest::AppendPinnedPopupText { text } => {
                match send_extension_action(
                    &endpoint,
                    &ExtensionActionRequest::AppendPopupText { text },
                ) {
                    Ok(ExtensionActionResponse::PopupUpdated { updated }) => {
                        IpcResponse::PopupUpdated { updated }
                    }
                    Ok(_) => IpcResponse::PopupUpdated { updated: false },
                    Err(err) => IpcResponse::Error {
                        message: err.to_string(),
                    },
                }
            }
            _ => IpcResponse::Error {
                message: "unexpected".to_string(),
            },
        }),
    )
    .expect("start host ipc");

    let client = IpcClient::new(host.local_addr().to_string());
    let desc = UiActionDescriptor {
        id: "ollama.open".to_string(),
        extension_id: "yomichan-ollama".to_string(),
        label: None,
        icon: Some("languages".to_string()),
        tooltip: Some("Translate".to_string()),
        slots: vec![
            SLOT_SEARCH_HEADER.to_string(),
            SLOT_SENTENCE_TOOLBAR.to_string(),
        ],
        endpoint: ext_server.local_addr().to_string(),
        order: 0,
    };
    client
        .register_ui_actions("yomichan-ollama", vec![desc.clone()])
        .expect("register ui actions");

    let search_actions = client
        .list_ui_actions(Some(SLOT_SEARCH_HEADER))
        .expect("list search actions");
    assert_eq!(search_actions, vec![desc]);

    client
        .invoke_ui_action(UiActionContext {
            action_id: "ollama.open".to_string(),
            slot: SLOT_SENTENCE_TOOLBAR.to_string(),
            text: "se ha hecho".to_string(),
            target: Some("se ha".to_string()),
            source_lang: Some("es".to_string()),
            profile: Some("Spanish".to_string()),
            definition_hint: None,
            anchor: None,
            auto_pin: false,
            surrounding_context: Some("Previous lines:\n- Hola".to_string()),
        })
        .expect("invoke ui action");

    send_extension_action(
        &ext_server.local_addr().to_string(),
        &ExtensionActionRequest::HidePopup { force: false },
    )
    .expect("hide popup");
    send_extension_action(
        &ext_server.local_addr().to_string(),
        &ExtensionActionRequest::ProfileChanged {
            profile: "German".to_string(),
            language: "de".to_string(),
        },
    )
    .expect("profile changed");
    assert!(matches!(
        send_extension_action(
            &ext_server.local_addr().to_string(),
            &ExtensionActionRequest::SetPopupSuspended { suspended: true },
        )
        .expect("suspend popup"),
        ExtensionActionResponse::PopupVisibility { active: false }
    ));
    assert_eq!(
        client
            .get_extension_popup_state()
            .expect("get_extension_popup_state through host"),
        ExtensionPopupState {
            open: true,
            pinned: true,
            active: false,
        }
    );
    assert!(
        client
            .append_pinned_popup_text("weil es regnet.")
            .expect("append_pinned_popup_text through host")
    );
    send_extension_action(
        &ext_server.local_addr().to_string(),
        &ExtensionActionRequest::Shutdown,
    )
    .expect("shutdown");

    let seen = captured.lock().unwrap();
    assert!(matches!(seen[0], ExtensionActionRequest::Ping));
    assert!(matches!(seen[1], ExtensionActionRequest::Invoke { .. }));
    assert!(matches!(
        seen[2],
        ExtensionActionRequest::HidePopup { force: false }
    ));
    assert!(matches!(
        seen[3],
        ExtensionActionRequest::ProfileChanged { .. }
    ));
    assert!(matches!(
        seen[4],
        ExtensionActionRequest::SetPopupSuspended { suspended: true }
    ));
    assert!(matches!(seen[5], ExtensionActionRequest::GetPopupState));
    assert!(matches!(
        &seen[6],
        ExtensionActionRequest::AppendPopupText { text } if text == "weil es regnet."
    ));
    assert!(matches!(seen[7], ExtensionActionRequest::Shutdown));

    client
        .unregister_ui_actions("yomichan-ollama")
        .expect("unregister");
    assert!(
        client
            .list_ui_actions(None)
            .expect("list after unregister")
            .is_empty()
    );
}

#[test]
fn find_and_overwrite_anki_note_roundtrip() {
    let host = IpcServer::start(
        "127.0.0.1:0",
        Arc::new(|req| match req {
            IpcRequest::FindAnkiNotes { term } => IpcResponse::AnkiNotesFound {
                notes: vec![AnkiNoteMatch {
                    note_id: 123456,
                    term,
                    sentence_preview: Some("例文です".to_string()),
                }],
            },
            IpcRequest::OverwriteAnkiNote { note_id, draft } => IpcResponse::CardUpdated {
                target: "anki".to_string(),
                id: note_id,
                term: draft.term,
            },
            other => IpcResponse::Error {
                message: format!("unexpected request: {other:?}"),
            },
        }),
    )
    .expect("start mock ipc server");

    let client = IpcClient::new(host.local_addr().to_string());
    let found = client.find_anki_notes("食べる").expect("find_anki_notes");
    assert_eq!(
        found,
        vec![AnkiNoteMatch {
            note_id: 123456,
            term: "食べる".to_string(),
            sentence_preview: Some("例文です".to_string()),
        }]
    );

    let updated = client
        .overwrite_anki_note(
            123456,
            DraftNotePayload {
                term: "食べる".to_string(),
                reading: "たべる".to_string(),
                definition: "to eat".to_string(),
                sentence: Some("ご飯を食べる".to_string()),
                audio_path: None,
                image_path: None,
                tags: vec!["mpv".to_string()],
                serialized_entry_json: None,
                profile: None,
            },
        )
        .expect("overwrite_anki_note");
    assert_eq!(
        updated,
        CardUpdated {
            target: "anki".to_string(),
            id: 123456,
            term: "食べる".to_string(),
        }
    );
}

#[test]
fn compute_popup_origin_below_prefers_below_when_space_permits() {
    let (x, y) = compute_popup_origin_below(
        Some(PopupAnchor {
            x: 400.0,
            top_y: 40.0,
            bottom_y: 70.0,
        }),
        460.0,
        320.0,
        0.0,
        0.0,
        1920.0,
        1080.0,
    );
    assert_eq!((x, y), (170.0, 78.0));
}

#[test]
fn ui_action_context_defaults_surrounding_context_for_legacy_json() {
    let legacy = r#"{
        "action_id": "ollama.open",
        "slot": "sentence.toolbar",
        "text": "¡Vacinante!"
    }"#;
    let ctx: UiActionContext = serde_json::from_str(legacy).expect("parse legacy UiActionContext");
    assert_eq!(ctx.surrounding_context, None);
    assert!(!ctx.auto_pin);
}

#[test]
fn get_selected_entry_roundtrip_some_and_none() {
    use crate::{SelectedEntrySnapshot, SelectedEntrySource};
    use yomichanrs_models::TermDictionaryEntry;

    let sample_entry: TermDictionaryEntry = serde_json::from_value(serde_json::json!({
        "entry_type": "term",
        "is_primary": true,
        "text_processor_rule_chain_candidates": [],
        "inflection_rule_chain_candidates": [],
        "score": 0,
        "frequency_order": 0,
        "dictionary_alias": "wty",
        "dictionary_index": 0,
        "source_term_exact_match_count": 1,
        "match_primary_reading": true,
        "max_original_text_length": 6,
        "headwords": [],
        "definitions": [],
        "pronunciations": [],
        "frequencies": []
    }))
    .expect("construct TermDictionaryEntry");
    let expected = SelectedEntrySnapshot {
        source: SelectedEntrySource::Popup,
        entry_idx: 1,
        entry: sample_entry,
        query: "suelta".to_string(),
        matched_text: "suelta".to_string(),
        sentence: Some("no me suelta".to_string()),
    };

    let expected_srv = expected.clone();
    let call = std::sync::Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let call_srv = call.clone();
    let server = IpcServer::start(
        "127.0.0.1:0",
        std::sync::Arc::new(move |req| match req {
            IpcRequest::GetSelectedEntry => {
                let n = call_srv.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
                if n == 0 {
                    IpcResponse::SelectedEntry {
                        selection: Some(expected_srv.clone()),
                    }
                } else {
                    IpcResponse::SelectedEntry { selection: None }
                }
            }
            _ => IpcResponse::Error {
                message: "unexpected".to_string(),
            },
        }),
    )
    .expect("start server");

    let client = IpcClient::new(server.local_addr().to_string());
    assert_eq!(client.get_selected_entry().unwrap(), Some(expected));
    assert_eq!(client.get_selected_entry().unwrap(), None);
}
