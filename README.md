# ycdrs

[![yomichan_app](https://img.shields.io/crates/v/yomichan_app.svg?label=yomichan_app)](https://crates.io/crates/yomichan_app)
[![yomichan_gpui](https://img.shields.io/crates/v/yomichan_gpui.svg?label=yomichan_gpui)](https://crates.io/crates/yomichan_gpui)
[![yomichan_ipc](https://img.shields.io/crates/v/yomichan_ipc.svg?label=yomichan_ipc)](https://crates.io/crates/yomichan_ipc)

A pure-Rust, GPU-accelerated ([`GPUI`](https://www.gpui.rs/)) dictionary app built on [`yomichan_rs`](https://github.com/aramrw/yomichan_rs), and it can be extended by other programs over local IPC.

<img src="assets/search.png" height="60%" width="60%"></img>

## Features

- **Yomitan dictionary support**. Imports dictionaries with [`importer`](https://github.com/aramrw/importer) and tracks supported languages in [`deinflector`](https://github.com/aramrw/deinflector).
- **Rich entry rendering**: Built-in pure-Rust CSS renderer so Yomitan definitions look as they do in the browser without JavaScript.
- **Anki integration**: Queue drafts locally or push directly to Anki via [`anki_direct`](https://github.com/aramrw/anki_direct).

<img src="assets/anki.png" height="60%" width="60%"></img>

- **Dictionary management**: Drag-and-drop reordering, grouping, and per-profile settings from the Dictionaries page.

<img src="assets/dictionaries.png" height="60%" width="60%"></img>

- **Floating popup**: A reusable, pinnable lookup popup any extension can anchor anywhere on screen.

## Extensions

Managed from the **Extensions** tab via declarative `*.toml` manifests (`on_demand` / `background` modes, auto-start, and custom `[[actions]]`) talking to `yomichan-app` over local TCP IPC (`yomichan_ipc`). Install via **Install Extension…** or `<extension> --install-extension`.

<img src="assets/extensions.png" height="60%" width="60%"></img>

See [docs/extensions.md](docs/extensions.md) to write your own extension.

### mpv subtitle overlay: [`ycdrs_mpv`](https://github.com/aramrw/ycdrs_mpv)

Hover any word in mpv subtitles to get an instant lookup popup and mine sentence/audio/image cards to Anki — with a built-in video/folder picker and zero mpv config required.

<img src="assets/mpv.jpg" height="60%" width="60%"></img>

## Workspace layout

| Crate | Description |
|---|---|
| `yomichan_app` | The `yomichan-app` binary (GUI host and IPC server) |
| `yomichan_gpui` | Shared GPUI views: search, lookup, Anki, dictionaries, extensions, settings |
| `yomichan_ipc` | IPC protocol and client for extensions |

## Building

```sh
git clone https://github.com/aramrw/ycdrs &&
cargo +nightly install --path "ycdrs/yomichan_app"
```

## License

GPL-3.0-or-later
