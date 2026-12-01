# ycdrs

A pure-Rust, GPU-accelerated ([`GPUI`](https://www.gpui.rs/)) dictionary app built on [`yomichan_rs`](https://github.com/aramrw/yomichan_rs). It is a lightweight, Yomitan-style lookup host with Anki mining, and it can be extended by other programs over local IPC.

<img src="assets/search.png" height="60%" width="60%"></img> 

## Features

- **Yomitan dictionary support**. Supported languages tracked in the [`Deinflector`](https://github.com/aramrw/deinflector) library repo.
- **Rich entry rendering**:A built-in CSS renderer, and styles dictionary HTML without javascript so yomitan definitions look exactly as they do in the browser.
- **Anki integration**: Save notes inside the gui without pushing to Anki. Uses my [`anki_direct`](https://github.com/aramrw/anki_direct) library.
- **Dictionary management**: add, remove and reorder dictionaries from the Dictionaries page.
- **Floating popup**: a reusable, pinnable lookup popup that any extension can embed into any program 

## Extensions

`yomichan-app` exposes a loopback TCP IPC server (`yomichan_ipc`), so external programs can run lookups, show popups and mine cards through the app. Extensions are registered in the **Settings → Extensions** page and appear under **EXTENSIONS** in the sidebar. In-process Rust page extensions can also implement `YomichanPageExtension`.

### mpv subtitle overlay: [`ycdrs_mpv`](https://github.com/aramrw/ycdrs_mpv)

Hover any word in the subtitles of a video playing in mpv to get an instant lookup popup, then save it to Anki.

<img src="assets/mpv.jpg" height="60%" width="60%"></img> 

## Workspace layout

| Crate | Description |
|---|---|
| `yomichan_app` | The `yomichan-app` binary (GUI host and IPC server) |
| `yomichan_gpui` | Shared GPUI views: search, lookup, Anki, dictionaries, settings |
| `yomichan_ipc` | IPC protocol and client for extensions |

## Building

```sh
git clone https://github.com/aramrw/ycdrs &&
cargo +nightly install --path "ycdrs/yomichan_app"
```

## License

GPL-3.0-or-later
