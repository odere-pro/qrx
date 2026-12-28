---
description: "Runs the two-way app, its screen, the menus, the keys and the progress view."
tags: [agents, terminal]
timestamp: 2026-12-28T19:23:27Z
---

# terminal

**Bottom line:** Runs the two-way app, its screen, the menus, the keys and the progress view.

## Why

The sender and the receiver show the same states and take the same keys. One folder keeps them equal.

## How

| File | What it holds |
|---|---|
| `control.rs` | The states of a transfer, and the keys that pause and stop it |
| `app.rs` | The two-way app of `qrx` with no command: the live loop, the camera thread, the keys and the result |
| `board.rs` | The places on the screen and all texts of the app. It draws nothing |
| `checklist.rs` | The choice of files on the receiving side |
| `guide.rs` | The prompt for paths and folders |
| `picker.rs` | The menu, for example for several cameras |
| `progress.rs` | The progress bar, the file status and what the camera sees |
| `mod.rs` | The module list of the folder |

- **App:** transfer logic goes to `two_way`, not here. `board.rs` takes a `Scene` and gives text blocks, so a test needs no terminal.
- **Loop:** it waits at most `LONGEST_WAIT` for a key. The codes thus stay live while a person types or chooses.
- **Goodbye:** if the other side left first, the app shows its codes for `GOODBYE` more, so that the other side sees the answer.
- **Test screen:** `--test-screen` writes both codes as one picture, and `--source watch:` reads the picture of the other process.
- **Keys:** `control.rs` turns off line input but keeps Ctrl-C as a signal. It restores the terminal in every case.
- **Redraw:** a second thread draws the progress when the camera gives no picture.
