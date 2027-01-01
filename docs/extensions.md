# Extensions

`yomichan-app` runs a local loopback TCP NDJSON server (`yomichan_ipc`) so external tools can query dictionaries, drive the floating popup, and queue Anki drafts.

## Installing

Place `*.toml` manifests in the extensions directory:

| OS | Directory |
|---|---|
| macOS | `~/Library/Application Support/yomichan_rs/extensions` |
| Linux | `~/.local/share/yomichan_rs/extensions` |
| Windows | `%APPDATA%\yomichan_rs\extensions` |

Or install from the **Extensions** tab via **Install Extension…** (accepts a `.toml` manifest, a directory containing `extension.toml`, or a binary) or via `<extension> --install-extension`.

## Manifest (`*.toml`)

| Field | Type | Default | Description |
|---|---|---|---|
| `name` | string | required | Display name |
| `description` | string | `none` | Short description |
| `version` | string | `none` | Version badge |
| `command` | string | required | Binary path or command name |
| `args` | string[] | `[]` | Arguments passed on launch |
| `mode` | `"on_demand"` \| `"background"` | `"on_demand"` | `"on_demand"` shows Open/Stop; `"background"` starts automatically when enabled |
| `enabled` | bool | `true` | Enabled toggle |
| `auto_start` | bool | `false` | Auto-start on `yomichan-app` launch (`on_demand`) |
| `launch_label` | string | `"Open"` | Custom primary button label (`on_demand`) |
| `[[actions]]` | table[] | `[]` | Extra buttons (`label`, `icon`, `args` or `open_path`) |

`yomichan-app` injects `YOMICHAN_IPC_ADDR` (default `127.0.0.1:19633`) when spawning `command` or `[[actions]]`.

### Examples

On-demand GUI extension with a custom settings action:

```toml
name = "mpv Subtitle Overlay"
description = "Always-on-top GPUI subtitle hover lookup & ffmpeg Anki media miner for mpv"
version = "0.1.0"
command = "/path/to/yomichan-mpv"
mode = "on_demand"
enabled = true
auto_start = false
launch_label = "Open"

[[actions]]
label = "Config"
icon = "settings"
args = ["--config"]
```

Silent background extension (no Open button rendered):

```toml
name = "Clipboard Watcher"
description = "Automatic lookup on clipboard copy"
command = "/path/to/yomichan-clip"
mode = "background"
enabled = true
```

## TCP IPC Protocol (`yomichan_ipc`)

Newline-delimited JSON over `127.0.0.1:19633` (`YOMICHAN_IPC_ADDR`):

| Request `type` | Fields | Response `type` |
|---|---|---|
| `ping` | — | `pong` |
| `get_status` | — | `status` (`language`, `profile`, `dictionary_count`, `pending_drafts`) |
| `lookup` | `text`, `byte_offset?` | `lookup_result` (`matched_text`, `matched_byte_len`, `entries_json`) |
| `open_search` | `query`, `focus?` | `ok` |
| `hover_search` | `text`, `byte_offset`, `focus?`, `prefer_popup?`, `anchor?` | `hover_match` |
| `show_popup` | `text`, `byte_offset?`, `sentence?`, `anchor?` | `hover_match` |
| `hide_popup` | `force?` | `ok` |
| `queue_anki_draft` | `draft` (`DraftNotePayload`) | `draft_queued` (`id`) |
| `register_ui_actions` | `extension_id`, `actions` (`UiActionDescriptor[]`) | `ok` |
| `unregister_ui_actions` | `extension_id` | `ok` |
| `list_ui_actions` | `slot?` (`"search.header"`, `"popup.header"`, `"sentence.toolbar"`) | `ui_actions` (`actions`) |
| `invoke_ui_action` | `context` (`UiActionContext`) | `ok` |
| `get_extension_popup_state` | — | `extension_popup_state` (`open`, `pinned`, `active`) |
| `get_selected_entry` | — | `selected_entry` (`selection?`: `SelectedEntrySnapshot`) |
| `append_pinned_popup_text` | `text` | `popup_updated` (`updated`) |

### Dynamic UI Action Slots

Extensions can run a loopback `yomichan_ipc::ExtensionActionServer` and register `UiActionDescriptor` buttons into named host slots (`search.header`, `popup.header`, `sentence.toolbar`). Clicking a slot button invokes the extension's endpoint with `UiActionContext` (`text`, `target`, `source_lang`, `profile`, `definition_hint`, `anchor`, `auto_pin`, `surrounding_context`).

Extensions with floating popups can also handle `get_popup_state` (returning `popup_state` with `open`, `pinned`, `active`) and `append_popup_text` (returning `popup_updated` with `updated`). External hosts such as `yomichan-mpv` use these through `yomichan-app` so `Shift+→` can append the next subtitle line to a pinned popup and re-run it without coupling extensions directly.

Rust extensions can use `yomichan_ipc::IpcClient` directly:

```rust
use yomichan_ipc::{IpcClient, default_ipc_addr};

let addr = std::env::var("YOMICHAN_IPC_ADDR").unwrap_or_else(|_| default_ipc_addr());
let client = IpcClient::new(addr);
client.ping()?;
client.show_popup("食べる", Some(0), None, None)?;
```

## In-Process Page Extensions

Compiled-in Rust sidebar tabs can implement `yomichan_gpui::YomichanPageExtension` and pass them to `AppShell::new`.
