# Extensions

`ycdrs` runs a local loopback TCP NDJSON server (`ycdrs-ipc`) so external tools can query dictionaries, drive the floating popup, register slot buttons, and queue Anki drafts.

## Extension SDK Crates

Extensions sit **below** the desktop app so editing `ycdrs-ui`, `ycdrs-core`, or `yomichan_rs` never forces extensions to rebuild:

- **`ycdrs-ipc`** (100% **stable** Rust — zero SQLite, zero `rodio`, zero GPUI, zero `yomichan_rs` engine):
  - IPC client/server & protocol: `IpcClient`, `IpcServer`, `ExtensionActionServer`, `IpcRequest`/`IpcResponse`, `PopupAnchor`, `payload_from_entry`, `snap_byte_offset_to_word_start`.
  - Manifests & paths: `ExternalExtensionManifest`, `ExtensionMode`, `ExtensionAction`, `default_extensions_dir()`, `default_ui_settings_path()`, `default_extension_config_path(id)`, and **`install_current_exe_manifest(slug, manifest)`**.
  - Lifecycle: **`HostWatchdog::install(host_pid)`** (handles `SIGINT`/`SIGTERM` and exits cleanly when the spawning `ycdrs` host terminates — zero `unsafe` boilerplate needed in extensions).
- **`ycdrs-ext-ui`** (thin **GPUI** helper kit — zero SQLite, zero `rodio`, zero desktop app views):
  - `popup_bounds_for_anchor` / `popup_bounds_for_anchor_below`
  - `HoverText`, `ScanText`, `char_range_at`
  - `AnkiTermSearchInput` + `ipc_anki_search_fn`
  - `resolve_icon_name`
  - `activate_app(cx)` (handles macOS `NSApplication::activate`)

Use **only `ycdrs-ipc`** for headless/CLI/background extensions (e.g., audio trimmers, clipboard watchers, Anki helpers). Add **`ycdrs-ext-ui`** (+ `gpui-kit`) only if your extension renders a floating GPUI popup or window.

## Installing

Place `*.toml` manifests in the extensions directory:

| OS | Directory |
|---|---|
| macOS | `~/Library/Application Support/yomichan_rs/extensions` |
| Linux | `~/.local/share/yomichan_rs/extensions` |
| Windows | `%APPDATA%\yomichan_rs\extensions` |

*(The on-disk data directory remains `yomichan_rs` so existing databases, drafts, and settings are preserved.)*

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
| `auto_start` | bool | `false` | Auto-start on `ycdrs` launch (`on_demand`) |
| `launch_label` | string | `"Open"` | Custom primary button label (`on_demand`) |
| `[[actions]]` | table[] | `[]` | Extra buttons (`label`, `icon`, `args` or `open_path`) |

`ycdrs` injects `YOMICHAN_IPC_ADDR` (default `127.0.0.1:19633`) and `YOMICHAN_HOST_PID` when spawning `command` or `[[actions]]`.

### Minimal `--install-extension` Example

```rust
use ycdrs_ipc::{
    ExtensionAction, ExtensionMode, ExternalExtensionManifest, install_current_exe_manifest,
};

let dest = install_current_exe_manifest(
    "ycdrs-example",
    ExternalExtensionManifest {
        name: "Example Tool".to_string(),
        description: Some("Headless helper extension".to_string()),
        version: Some(env!("CARGO_PKG_VERSION").to_string()),
        command: String::new(), // auto-filled with canonical current_exe()
        args: Vec::new(),
        mode: ExtensionMode::Background,
        enabled: true,
        auto_start: true,
        launch_label: None,
        actions: vec![ExtensionAction {
            label: "Config".to_string(),
            icon: Some("settings".to_string()),
            args: vec!["--config".to_string()],
            open_path: None,
        }],
    },
)?;
```

### Minimal Lifecycle & IPC Client Example

```rust
use ycdrs_ipc::{HostWatchdog, IpcClient, default_ipc_addr};

let addr = std::env::var("YOMICHAN_IPC_ADDR").unwrap_or_else(|_| default_ipc_addr());
let host_pid = std::env::var("YOMICHAN_HOST_PID").ok().and_then(|s| s.parse().ok());
let watchdog = HostWatchdog::install(host_pid);

let client = IpcClient::new(addr);
client.ping()?;
client.show_popup("食べる", Some(0), None, None)?;

if watchdog.should_shutdown() {
    // Exit cleanly when SIGINT/SIGTERM arrives or ycdrs closes
}
```

## TCP IPC Protocol (`ycdrs-ipc`)

Newline-delimited JSON over `127.0.0.1:19633` (`YOMICHAN_IPC_ADDR`):

| Request `type` | Fields | Response `type` |
|---|---|---|
| `ping` | — | `pong` |
| `get_status` | — | `status` (`language`, `profile`, `dictionary_count`, `pending_drafts`) |
| `lookup` | `text`, `byte_offset?` | `lookup_result` (`query`, `matched_text`, `matched_byte_len`, `entries`) |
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

## In-Process Page Extensions

Compiled-in Rust sidebar tabs can implement `ycdrs_ui::YomichanPageExtension` and pass them to `AppShell::new`.
