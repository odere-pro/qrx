---
description: "The map of the seven feature folders and their imports."
tags: [agents, src]
timestamp: 2026-12-28T19:23:26Z
---

# src

**Bottom line:** `src/` holds seven feature folders, the command line in `main.rs` and the crate root in `lib.rs`.

## Why

A folder for each feature keeps its facts and open items next to its code. A reader opens one folder, not 20 modules.

## How

| Feature | What it does | Imports |
|---|---|---|
| `payload` | Packs files, splits them into packets and puts them back | `sender`, `terminal` |
| `optics` | Draws QR codes, reads them and opens each picture source | `payload`, `sender`, `terminal` |
| `sender` | Shows a transfer as QR frames or writes the frames to images | `payload`, `optics`, `receiver`, `terminal` |
| `receiver` | Collects packets, checks the hash and writes the files | `payload`, `optics`, `terminal` |
| `terminal` | The two-way app, its screen, menus, keys and the progress view | `payload`, `optics`, `sender`, `two_way` |
| `two_way` | The engine and the session for transfers in both directions | `payload`, `sender`, `receiver`, `terminal`, `checks` |
| `checks` | Simulated camera, comparison and self-test | `payload`, `optics`, `sender`, `receiver` |

- **Imports column:** it lists code imports. Unit tests may import more.
- **Module paths:** `lib.rs` exports each module again at the crate root. Write `crate::recv`, not `crate::receiver::recv`.
- **Format:** do not run `cargo fmt`. The code is written by hand with lines up to 140 characters, and the default format changes each file.
- **Command line:** `main.rs` holds the options, the help text and the exit codes. It holds no transfer logic.

### Add a module

1. Put the file in its feature folder and add it to the `mod.rs` of that folder.
2. Add its name to the export line of the feature in `lib.rs`.
3. Add its row to the file table of the folder `AGENTS.md`.
4. Run `make lint-context`.
