# ycdrs

A pure-Rust, GPU-accelerated ([GPUI](https://www.gpui.rs/)) dictionary app built on [`yomichan_rs`](https://github.com/aramrw/yomichan_rs). It is a lightweight, Yomitan-style lookup host with Anki mining, and it can be extended by other programs over local IPC.

![Search window](assets/search.png)

## Features

- **Multi-language lookup**: Japanese, Spanish and English, with per-language deinflection and a language badge showing active dictionaries (e.g. `4/9 dicts`).
- **Yomitan dictionary support**: import Yomitan-format dictionaries (terms, term meta, kanji) and enable or disable them per language.
- **Rich entry rendering**: structured glossaries, collapsible Grammar and Etymology sections, tags (`vr`, `col`, ...), and frequency badges with per-dictionary ranks, e.g. `Leipzig Spanish Web: 45224 (10)`. A built-in CSS renderer styles dictionary HTML.
- **Anki integration**: an **In Anki** or **Save** badge shows whether a word is already a note. Mining queues a pending draft, which you can review and push to Anki from the Anki page. Setup lives in the same page.
- **Dictionary management**: add, remove and reorder dictionaries from the Dictionaries page.
- **Light and dark themes** and a raw **HTML** view of any result.
- **Floating popup**: a reusable, pinnable lookup popup that extensions can drive.

## Extensions

`yomichan-app` exposes a loopback TCP IPC server (`yomichan_ipc`), so external programs can run lookups, show popups and mine cards through the app. Extensions are registered in the **Settings → Extensions** page and appear under **EXTENSIONS** in the sidebar. In-process Rust page extensions can also implement `YomichanPageExtension`.

### mpv subtitle overlay: [`ycdrs_mpv`](https://github.com/aramrw/ycdrs_mpv)

Hover any word in the subtitles of a video playing in mpv to get an instant lookup popup, then save it to Anki.

[![mpv extension](assets/mpv.jpg)](https://github.com/aramrw/ycdrs_mpv)

## Workspace layout

| Crate | Description |
|---|---|
| `yomichan_app` | The `yomichan-app` binary (GUI host and IPC server) |
| `yomichan_gpui` | Shared GPUI views: search, lookup, Anki, dictionaries, settings |
| `yomichan_ipc` | IPC protocol and client for extensions |

## Building

```sh
cargo run --release -p yomichan_app
```

## License

GPL-3.0-or-later
