---
description: "The map and the rules of the test files."
tags: [agents, tests]
timestamp: 2026-12-28T19:23:28Z
---

# tests

**Bottom line:** `synthetic.rs`, `link.rs` and `session.rs` test transfers in memory. `app.rs` and `e2e.rs` test the real binary.

## Why

Unit tests in each module check hard logic. These files check what a user sees: the files, the messages and the exit codes.

## How

| File | What it holds |
|---|---|
| `synthetic.rs` | Pack, frame sequence, faulty channel, read back and compare, all in memory |
| `link.rs` | Two two-way engines and a faulty channel, all in memory |
| `session.rs` | Two two-way sessions with real folders: the choice, the status of each file, a restart, kept packets and errors |
| `app.rs` | Two linked binaries in two pseudo-terminals. Each one reads a picture of the other screen |
| `e2e.rs` | The one-way commands of the binary with the clean, lossy and camera channels, video, a pseudo-terminal, interrupts and refusals |

- **Unit tests:** they sit in a `tests` module at the end of each source file, not here.
- **Missing tools:** some tests need `ffmpeg` or `script`. Without the tool, a test prints `SKIPPED` and passes. Report each skipped test.
- **Screen of the app:** `app.rs` rebuilds the screen from the terminal recording. Set `QRX_SHOW=1` to write both screens to `qrx-screens.txt` in the temporary folder.
- **No hardware:** no test opens a real camera or a real screen.
- **State in `tests/app.rs`:** wait for the mark of the state in the bar, such as `✓ finished`. The word `finished` is also in a log line that comes earlier.
- **No process stays:** start each app in `tests/app.rs` through `Laptop::open`. When a `Laptop` is dropped, also in a panic, it stops the app and waits until it is gone. A loop in the shell checks each second that the test run is alive, and it stops the app after a SIGKILL of the run. `typed` in `tests/e2e.rs` has the same loop.
- **Missing picture:** `--source watch:<file>` waits for a file that is not there, because one app always starts before the other. A missing file thus does not end the app.
