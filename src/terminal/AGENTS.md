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
| `tempo.rs` | `Tempo`: the pictures per second and the use of colour, from the codes that arrive at the other side. `Steady`: the rate of the small code. `Phase`: the picture clock |
| `journal.rs` | `Journal`: the log file of a session, one JSON object on each line. `Gauge`: the size of the codes in the camera picture |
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
- **Calm rate:** `Tempo::fps` gives 5 pictures each second while this side has no answer to follow. This is before the link, while the link is lost, while the side waits, and on a side that only receives. A transfer still starts at 15 and goes up to 30. A fixed `--fps` is not affected.
- **Steady small code:** `Steady` changes the system code at most 4 times each second, every 250 ms. A camera picture that mixes two screen pictures thus still reads it.
- **Picture clock:** every 2 s, `Phase` compares the codes that arrived with the codes that this side showed. If less than 80 % arrived, the next picture comes a quarter of a picture period later. If the loss comes back within 20 s, `Phase` moves three quarters, which is the other direction, and it keeps the direction that held longer. In the model with 6 ms exposure, the share of pictures that arrive goes from 0.82 to between 0.89 and 0.98. This moves the screen pictures away from the moment when the camera takes its picture. Its test uses a model of a drifting camera, not a real camera.
- **Colour:** colour is used only while this side sends, never for the answer of the receiver, because only then `Link::progress` can show that it fails. Below 36 % for two windows, `Tempo` turns colour off and tries again after 60 s, then 120 s, and so on. A window in which colour is read sets the wait back to 60 s.
- **Session log:** `Journal` writes `start`, each new entry of `Log`, a `sample` every 2 s and `end`. `Log::told` counts the entries, so that each one is written one time. The file has the mode 600, because it holds file names. If the file cannot be written, the app tells it one time and continues. `QRX_LOG_DIR` gives the folder in tests, so that no test writes to the home folder. The section "A `sample` line" names the fields of a sample.
- **Size of the codes:** `Gauge` computes the width of one square of the other screen in camera pixels. It uses `sizes` and `span` of `decode::Reading`, which `src/optics/AGENTS.md` describes. The small code does not count.
- **Font hint:** on the side that receives, while it is linked and reads data codes, the place under the small code says `One square of the other screen is N camera pixels wide.` With N of 5.0 or more it adds `The font there can be smaller: more codes fit.` With N below 3.5 it adds `If codes are lost, make the font there larger.` Both limits come from the simulated camera and are not confirmed with a real camera.
- **Small place:** below 12 rows, the place shows the log, and `h` changes to the files.
- **Bar:** each coloured part is a block of its own, and the blocks fill the line. An icon must have the width 1 in `progress::width`. Add a new icon there.

### A `sample` line

Both laptops write the same fields every 2 s, so that the two logs can be compared. Each side writes every field. A field that does not apply is `null`.

| Field | What it holds |
|---|---|
| `at`, `unix` | The seconds since the start of the app, and the clock time. `unix` aligns the logs of two laptops |
| `state`, `look`, `window` | The state of the transfer, what this side sees of the other side, and the size of the window |
| `show` | What this side shows: `version`, `places`, `colour`, `fps`, `shifts`, `shown`, `held`, `read_percent`. `shifts` is the count of picture clock shifts |
| `sending`, `receiving` | Each one is `null` or has `bytes`, `of`, `files` and `of_files` |
| `link` | The counts of codes read, by kind: `data`, `system`, `own`, `other_session`, `other_version`, `damaged`, `foreign` |
| `sight` | `reads_system` and `reads_data`: this side reads the small code and a data code. `is_seen`: the other side reads this side |
| `camera` | `pictures`, `size`, `decode_ms`, `codes`, `found`, `read`, `module_px` and `fill` |
| `layers` | The names of the four numbers of `found` and `read` |

- **`found` and `read`:** each has four numbers: the gray picture, then red, green and blue. They include the small code, which each layer reads. `found` above `read` means that a code is seen but is not clear.
- **Sums:** `pictures`, `decode_ms`, `codes`, `found`, `read` and the counts of `link` are sums since the start of the app. Subtract the sample before to get the numbers of 2 s.
- **`module_px`:** the width of one square of the other screen in camera pixels, over the last 2 s.
- **`fill`:** the share of the camera picture that the codes cover, in percent of its width and of its height.
