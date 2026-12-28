---
description: "Runs the guided mode, the menus, the keys and the progress view."
tags: [agents, terminal]
timestamp: 2026-12-28T19:23:27Z
---

# terminal

**Bottom line:** Runs the guided mode, the menus, the keys and the progress view.

## Why

The sender and the receiver show the same states and take the same keys. One folder keeps them equal.

## How

| File | What it holds |
|---|---|
| `control.rs` | The states of a transfer, and the keys that pause and stop it |
| `guide.rs` | The guided mode of `qrx` with no command |
| `picker.rs` | The menu, for example for several cameras |
| `progress.rs` | The progress bar, the file status and what the camera sees |
| `mod.rs` | The module list of the folder |

- **Guided mode:** it runs the same code as `send` and `recv`. Do not add transfer logic here.
- **Keys:** `control.rs` turns off line input but keeps Ctrl-C as a signal. It restores the terminal in every case.
- **Redraw:** a second thread draws the progress when the camera gives no picture.
