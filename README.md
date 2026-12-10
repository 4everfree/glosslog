# glosslog: a translator and translation journal for selected text

A small GTK4 window for Wayland. Select text in any window (documentation in a
browser, a PDF in Okular, an article) and its translation appears in the
glosslog window. Uses about 40 MB of memory.

![glosslog in the Table view: the original on the left, the translation on the right](docs/screenshot.png)

**Platform:** Linux with Wayland only (selection tracking uses `wl-clipboard`).
Tested on CachyOS (Arch) with KDE Plasma 6; window tiling needs KDE, everything
else should work on any Wayland desktop.

## Why

- **Reading without losing focus.** No copying, no switching to a translator
  and back, no searching for where you stopped: the translation appears next
  to the text, and your eyes stay on the document.
- **Learning the language along the way.** Every sentence of the original
  stands next to its translation, so reading documentation shows how the same
  thought is expressed in both languages. Everything you translated stays in
  the journal.

## Features

- **Engines:** cloud ones via their CLIs (`claude`, `agy`) and local
  ones (Ollama, basalt). Switched in the window; if the main engine hits a rate
  limit, the translation automatically goes through the fallback engine.
- **Views:** a selector with three views: `Text` (only the translation),
  `Lines` (sentence by sentence, the original and the translation one under the
  other) and `Table` (the original on the left, the translation on the right).
  The EN↑ button highlights the original instead of the translation. Views
  switch without translating again; the Markdown export follows the view.
- **Journal** (a separate button, works with any view): on, every translated
  block stays as a card with its time; off, only the latest translation is
  shown. Each card has ⟳ (translate this block again with the current engine),
  compare and ✕. The journal persists across restarts and exports to Markdown. The
  order button puts the newest block at the top or the bottom; the export keeps
  the order on the screen. Sentences translated before are taken from memory,
  repeated selections are not translated again.
- **Engine comparison:** the compare button of a journal card translates the
  block with the engines and models you tick (every installed Ollama model is
  listed separately) and saves a Markdown file: a summary table with times,
  each sentence with all its translations, then every translation in full.
  Cloud engines run in parallel, local models one after another; the fallback
  engine is off so every answer comes from the engine it is labelled with.
- **Window tiling** (KDE Plasma): document on the left, translator on the right.

## Build requirements

| what | why | Arch / CachyOS | Debian / Ubuntu | Fedora |
|---|---|---|---|---|
| Rust 1.92+ and Cargo | compiler | `rustup` or `rust` | `rustup` (distro packages are usually older) | `rustup` |
| GTK 4.12+ (headers) | the window | `gtk4` | `libgtk-4-dev` | `gtk4-devel` |
| pkg-config, a C compiler | building the GTK bindings | `base-devel` | `build-essential pkg-config` | `gcc pkgconf-pkg-config` |

The easiest way to install Rust is [rustup](https://rustup.rs):
`curl --proto '=https' --tlsv1.2 -sSf https://sh.rustup.rs | sh`

## Build and install

```sh
cargo build --release
install -Dm755 target/release/glosslog ~/.local/bin/glosslog
```

The first build downloads and compiles the dependencies, which takes a few
minutes. Dependency versions are pinned in `Cargo.lock`, so everyone gets the
same build.

Tests: `cargo test`.

## Runtime requirements

Required:

- a **Wayland** session and `wl-clipboard` (`wl-paste` watches the selection);
- `curl`, for the local engines.

At least one translation engine:

| engine | what to install |
|---|---|
| `claude` | the [Claude Code](https://claude.com/claude-code) CLI, logged in; the model (haiku, sonnet, opus, fable) and the effort level are picked in the window settings |
| `agy` | the agy CLI, logged in; the model (from `agy models`) and the effort levels it offers are picked in the window settings |
| `ollama` | [Ollama](https://ollama.com) on `127.0.0.1:11434` and any model (`ollama pull …`); the model is picked in the window settings |
| `basalt` | a server on `127.0.0.1:33300` (OpenAI-compatible API) and a user systemd unit `basalt-inference.service` |

Optional:

- KDE Plasma 6 with `qdbus6`, for the "tile windows" button; in other desktops
  the button does nothing.

## Usage

```sh
glosslog                  # the window; all settings via the ⚙ button
glosslog --once "Text"    # translate to the terminal (or: echo Text | glosslog --once -)
glosslog --engine ollama  # start with this engine (-e); if the window is open, switch it there
glosslog -e ollama -m qwen3.6:27b --once "Text"   # engine and model for one run
glosslog -e claude -m sonnet --effort low --once "Text"   # effort (claude, agy) for one run
```

Quit with Ctrl+Q. Selections inside the translator window itself are ignored
(the translation can be copied).

Files:

- `~/.config/glosslog/settings.json`: settings;
- `~/.local/share/glosslog/journal.json`: the journal;
- `~/.local/share/glosslog/compare/*.md`: engine comparisons.

Environment variables: `GLOSSLOG_DEBUG=1` prints selection events to the
terminal; `GSK_RENDERER` defaults to `cairo` (less memory than GL).

## Code layout

| file | contents |
|---|---|
| `src/main.rs` | startup, `--once`, quitting, tests |
| `src/config.rs` | settings, engine list, prompt, engine commands |
| `src/text.rs` | cleaning the selection, splitting into sentences, the interlinear view |
| `src/engines.rs` | running translations, streamed answers, fallback engine, selection watching |
| `src/local.rs` | Ollama and basalt: starting, loading, unloading |
| `src/state.rs` | window state, cache, idle timer |
| `src/journal.rs` | the journal, sentence memory, Markdown export |
| `src/compare.rs` | translating one block with several engines, the comparison file |
| `src/ui.rs` | the window, buttons, settings panel, window tiling |

## License

Copyright (C) 2026 Vladislav Korobeinikov

GPL-3.0-or-later: you may use, modify and distribute this program, including
commercially, under the terms of the GNU General Public License version 3 or
any later version. Distributed modified versions must also be released under
the GPL with their source code. See [LICENSE](LICENSE).
