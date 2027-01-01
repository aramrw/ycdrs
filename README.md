# ycdrs

A pure-Rust, GPU-accelerated ([`GPUI`](https://www.gpui.rs/)) dictionary & mining desktop app built on [`yomichan_rs`](https://github.com/aramrw/yomichan_rs), with a lightweight Extension SDK for building fast-compiling headless or floating-popup extensions over local IPC.

Created and maintained by [@aramrw](https://github.com/aramrw).

<img src="assets/search.png" height="60%" width="60%"></img>

## Install

`ycdrs` is built from source using Rust so you always get the latest updates (no prebuilt binaries yet).

**1. Install Rust** (one-time setup):
- **macOS / Linux:**
  ```sh
  curl --proto '=https' --tlsv1.2 -sSf https://sh.rustup.rs | sh
  ```
- **Windows:** Download and run [rustup-init.exe](https://rustup.rs/).

Restart your terminal, then install the nightly toolchain (required by GPUI):
```sh
rustup toolchain install nightly
```

**2. Install `ycdrs`:**
```sh
cargo +nightly install ycdrs
# Or bleeding edge:
cargo +nightly install --git https://github.com/aramrw/ycdrs ycdrs
```

**3. Run it:**
```sh
ycdrs
```

### Optional First-Party Extensions

Pass any extensions in the **same** `cargo +nightly install` command so `gpui-kit` compiles only once, then register them:

```sh
cargo +nightly install ycdrs ycdrs-mpv ycdrs-ollama
ycdrs-mpv --install-extension
ycdrs-ollama --install-extension
```

Or, from a local clone (single workspace build so GPUI compiles only once across all three binaries):

```sh
cargo +nightly build --release -p ycdrs -p ycdrs-mpv -p ycdrs-ollama
cp target/release/ycdrs target/release/ycdrs-mpv target/release/ycdrs-ollama ~/.cargo/bin/
ycdrs-mpv --install-extension
ycdrs-ollama --install-extension
```

**Updating:** Re-run either command above (you can skip the `--install-extension` lines after the first setup unless an extension's manifest changes).

## Features

- **Yomitan dictionary support**: Imports dictionaries via `yomichanrs_importer` with multi-language deinflection (`deinflector`).
- **Rich entry rendering**: Pure-Rust HTML/CSS glossary renderer with zero JavaScript and zero WebView.
- **Anki integration**: Queue drafts locally or push directly to Anki via [`anki_direct`](https://github.com/aramrw/anki_direct).

<img src="assets/anki.png" height="60%" width="60%"></img>

- **Dictionary management**: Drag-and-drop reordering, grouping, and per-profile settings.

<img src="assets/dictionaries.png" height="60%" width="60%"></img>

- **Extensions & floating popup**: Declarative `*.toml` manifests (`on_demand` / `background`), dynamic UI action slots, and a reusable pinnable lookup popup.

<img src="assets/extensions.png" height="60%" width="60%"></img>

See [docs/extensions.md](docs/extensions.md) to write your own extension.

## Workspace Layout

| Crate | Path | Toolchain | Role |
| :--- | :--- | :--- | :--- |
| **`ycdrs-ipc`** | [`crates/ipc/`](crates/ipc/) | Stable | Headless Extension SDK: TCP NDJSON IPC, manifests, paths, `payload_from_entry`, `HostWatchdog` (zero SQLite/GPUI) |
| **`ycdrs-core`** | [`crates/core/`](crates/core/) | Stable | Headless app core: drafts DB, Anki cache, HTML DOM parser, `SharedYomichan`, UI config (zero GPUI by default) |
| **`ycdrs-ext-ui`** | [`crates/ext-ui/`](crates/ext-ui/) | Nightly | Thin GPUI extension helpers: `popup_bounds_for_anchor*`, `HoverText`, `ScanText`, `AnkiTermSearchInput`, `resolve_icon_name`, `activate_app` |
| **`ycdrs-ui`** | [`crates/ui/`](crates/ui/) | Nightly | Desktop GPUI views, CSS/HTML renderer, term audio, and extensible `AppShell` |
| **`ycdrs`** | [`crates/ycdrs/`](crates/ycdrs/) | Nightly | The `ycdrs` desktop binary (GUI host & IPC server) |
| **`ycdrs-mpv`** | [`extensions/mpv/`](extensions/mpv/) | Nightly | `mpv` subtitle hover lookup overlay & ffmpeg Anki media miner |
| **`ycdrs-ollama`** | [`extensions/ollama/`](extensions/ollama/) | Nightly | Local Ollama gloss/translate popup & prompt-preset daemon |

## Local Development

`ycdrs` depends on published crates.io versions of `yomichan_rs` so anyone can install it standalone. To edit `yomichan_rs`, `anki_direct`, and `ycdrs` side by side without publishing between edits, place a local `.cargo/config.toml` in the parent directory above the repos:

```toml
[patch.crates-io]
anki_direct = { path = "/path/to/anki_direct" }
deinflector = { path = "/path/to/yomichan_rs/crates/deinflector" }
yomichanrs_importer = { path = "/path/to/yomichan_rs/crates/importer" }
yomichanrs_models = { path = "/path/to/yomichan_rs/crates/models" }
yomichanrs_audio = { path = "/path/to/yomichan_rs/crates/audio" }
yomichan_rs = { path = "/path/to/yomichan_rs/crates/yomichan_rs" }
```

## License

GPL-3.0-or-later
