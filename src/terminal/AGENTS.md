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
| `tempo.rs` | `Tempo`: the pictures per second and the use of colour, from the codes that arrive at the other side |
| `journal.rs` | `Journal`: the log file of a session, one JSON object on each line |
| `picker.rs` | The menu, for example for several cameras |
| `progress.rs` | The progress bar, the file status and what the camera sees |
| `mod.rs` | The module list of the folder |

- **App:** transfer logic goes to `two_way`, not here. `board.rs` takes a `Scene` and gives text blocks, so a test needs no terminal.
- **Loop:** it waits at most `LONGEST_WAIT` for a key. The codes thus stay live while a person types or chooses.
- **State:** `state_part` in `board.rs` adds the link to the state of the engine. The JSON result and the exit code use only the state.
- **File lists:** a list follows the file that moves until a person scrolls. `board::scroll` gives the next place, and `Scroll` keeps it for each list.
- **Mouse wheel:** the app asks the terminal to send arrow keys for the wheel (mode 1007), so that text selection still works. It leaves this mode on at the end, because some terminals have it on by default.
- **Places:** the bar at the bottom has the status, the space under the small code has the hints and the keys, and the space below the codes has the files and the log. `h` hides the files. Each fact is on the screen once. The test `each_fact_is_on_the_screen_once` checks it.
- **Small window:** without room below the codes, the hints and the files share the space under the small code.
- **Goodbye:** if the other side left first, the app shows its codes for `GOODBYE` more, so that the other side sees the answer.
- **Test screen:** `--test-screen` writes both codes as one picture, and `--source watch:` reads the picture of the other process.
- **Keys:** `control.rs` turns off line input but keeps Ctrl-C as a signal. It restores the terminal in every case.
- **Redraw:** a second thread draws the progress when the camera gives no picture.
- **Codes:** `board::Grid` gives the count of data codes that fit. The app uses it while this side reads or has files to send, also before the link, so the link check covers the whole screen. It prefers a grid that leaves a place for the log. The version stays the same for a session, because the packet size depends on it.
- **Speed:** `Tempo` tries the next speed every 4 s and keeps it only if 5 % more codes arrive each second. It does not try a worse speed again for 60 s. A fixed `--fps` stops this.
- **Colour:** colour is used only while this side sends, never for the answer of the receiver, because only then `Link::progress` can show that it fails. Below 36 % for two windows, `Tempo` turns colour off and tries again after 60 s, then 120 s, and so on. A window in which colour is read sets the wait back to 60 s.
- **Session log:** `Journal` writes `start`, each new entry of `Log`, a `sample` every 2 s and `end`. `Log::told` counts the entries, so that each one is written one time. The file has the mode 600, because it holds file names. If the file cannot be written, the app tells it one time and continues. `QRX_LOG_DIR` gives the folder in tests, so that no test writes to the home folder.
- **Camera counts:** `found` and `read` of a sample have four numbers: the gray picture, then red, green and blue. They include the system code, which each layer reads. `found` above `read` means that a code is seen but is not clear.
- **Small place:** below 12 rows, the place shows the log, and `h` changes to the files.
- **Bar:** each coloured part is a block of its own, and the blocks fill the line. An icon must have the width 1 in `progress::width`. Add a new icon there.
