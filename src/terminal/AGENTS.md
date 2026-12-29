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
| `control.rs` | The states of a transfer, the keys that pause and stop it, and the key thread of the app |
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
- **Loop:** it waits at most `LONGEST_WAIT` for a key. The codes thus stay live while a person types or chooses. Each turn calls `follow_the_transfer` before `take_offer`, so the first turn always fills the window while the files are read, also if they are refused at once.
- **State:** `state_part` in `board.rs` adds the link to the state of the engine. The JSON result and the exit code use only the state.
- **File lists:** a list follows the file that moves until a person scrolls. `board::scroll` gives the next place, and `Scroll` keeps it for each list.
- **Mouse wheel:** the app asks the terminal to send arrow keys for the wheel (mode 1007), so that text selection still works. It leaves this mode on at the end, because some terminals have it on by default.
- **Places:** the bar at the bottom has the status, the space under the small code has the hints and the keys, and the space below the codes has the files and the log. `h` hides the files. Each fact is on the screen once. The test `each_fact_is_on_the_screen_once` checks it.
- **Small window:** without room below the codes, the hints and the files share the space under the small code.
- **Stop signal:** the first interrupt, terminate or hang-up signal closes the app as the `q` key does: the other side gets the goodbye, the camera stops, the terminal is given back and the log gets its `end` line. `source::stop_softly` turns this on for the app. A second signal stops at once. If the terminal is gone, the app ends without an error. If the two sides were linked and this side reads no small code and gets no key for `--idle` seconds, it closes with the note `the other side is not seen for 10 min: the app closed`. Open files get the status unfinished, the exit code is 2 if a transfer was open, and the kept packets stay for the next run.
- **Idle limit:** after a transfer ended, the app closes itself when both sides have nothing to do for `--idle` seconds, 600 by default. A key starts the time again, and `0` keeps the app open. The camera and the log thus stop without a person. If the other side does not answer the goodbye, the app waits 2 times `SILENCE` and closes. If the other side left first, the app shows its codes for `GOODBYE` more, so that the other side sees the answer.
- **Two arrangements:** `board::Seat` says where the small code sits, and it is at the top left in both. With `OwnColumn` it has a column of its own, and the data codes are to the right. With `FirstCell` the grid covers the full width, and the small code takes its first cell. `Grid::best` tries both for each version and keeps the one with more bytes. With equal bytes it keeps `OwnColumn`. A screen with one data code always uses `OwnColumn`, and `FirstCell` needs that this screen fits too.
- **Texts in the first cell:** with `FirstCell`, the hints are under the small code, in its cell. The files and the log take the first place with 12 rows, in this order: below the codes, beside the codes, the rest of the first cell. If no place has 12 rows, they take the first place with 5 rows. From version 16, that rest is the full space under the small code, and the hints then go to the right of the small code. A rest of 5 rows counts as a place for the log, and it shows the log or the files.
- **Shapes of the grid:** `Grid::largest` tries each count of columns and rows. It keeps the shape with the most codes within `--codes`. With equal counts it keeps the wider shape. The `start` line has `grid.seat`, and each `sample` has `show.seat`: `own column` or `first cell`.
- **Texts and the camera:** the test `a_camera_reads_each_code_with_the_texts_in_and_around_the_grid` draws the texts as marks around the codes. A simulated camera then reads each code in a dark and a light theme. No real camera has read this screen. The test `a_full_screen_of_a_16_inch_laptop_gets_these_codes` prints the codes and the bytes for 5 window sizes. The `before` numbers are fixed in the test: they come from the code before both arrangements and before the column counted as a place for the log. Run `cargo test --lib a_full_screen -- --nocapture`.
- **Test screen:** `--test-screen` writes all codes as one picture in the arrangement of the terminal, and `--source watch:` reads the picture of the other process.
- **Keys:** `control.rs` turns off line input but keeps Ctrl-C as a signal. It restores the terminal in every case. `control::Events` reads the keys in a thread of its own, and the loop takes them from a channel. The loop must not call `event::poll` or `event::read` itself. In crossterm 0.29, both repeat a failed read forever when the terminal is gone. Before 2026-12-29 the loop thus never saw the hang-up signal, and the app ran on without a window. Now the next draw fails, and the app ends with its `end` line in the log. The test `an_app_ends_when_its_terminal_window_is_closed` checks it.
- **Redraw:** a second thread draws the progress when the camera gives no picture.
- **Codes:** `board::Grid` gives the count of data codes that fit. The app uses it while this side reads or has files to send, also before the link, so the link check covers the whole screen. It prefers a grid that leaves a place for the log. The version stays the same for a session, because the packet size depends on it. A separate place of 5 rows counts as a place for the log. A column under the small code of 19 rows also counts: 7 rows for the hints and 12 for the files and the log, 41 columns wide.
- **Speed:** `Tempo` tries the next speed every 4 s and keeps it only if 5 % more codes arrive each second. It goes one step slower only after two windows in a row below 60 %, and it compares the slower speed with the mean of those two windows. One bad window is a short loss, which the picture clock handles. It tries a worse speed again after 12 s, then 24 s, 48 s and 60 s, and a speed that proves better starts at 12 s again. A fixed `--fps` stops this. In the real run of 2026-12-29 the older rule kept 24 pictures for 60 s after each bad window, 21 % of the time. `Tempo::hear` and `Phase::hear` get `peer.sees` in `look`: no speed above 1.1 times `fps` is tried, and the clock stays while `full_percent` is 90 or more.
- **Calm rate:** `Tempo::fps` gives 5 pictures each second while this side has no answer to follow. This is before the link, while the link is lost, while the side waits, and on a side that only receives. A transfer still starts at 15 and goes up to 30. A fixed `--fps` is not affected.
- **Steady small code:** `Steady` changes the system code at most 4 times each second, every 250 ms. A camera picture that mixes two screen pictures thus still reads it.
- **Picture clock:** every 1 s, `Phase` compares the codes that arrived with the codes that this side showed. If less than 90 % arrived, the next picture comes a quarter of a picture period later. If the loss comes back within 20 s, `Phase` moves three quarters, which is the other direction, and it keeps the direction that held longer. In the model with 6 ms exposure, the share of pictures that arrive goes from 0.82 to between 0.95 and 0.99. With the older values of 2 s and 80 % it was 0.89 to 0.98. This moves the screen pictures away from the moment when the camera takes its picture. Its test uses a model of a drifting camera, not a real camera. The clock stays while `peer.sees.full_percent` is 90 or more.
- **Colour:** colour is used only while this side sends, never for the answer of the receiver, because only then `Link::progress` can show that it fails. Below 36 % for two windows, or for one window if `peer.sees.layers` is 0 or 1, `Tempo` turns colour off and tries again after 60 s, then 120 s, and so on. A window in which colour is read sets the wait back to 60 s.
- **Session log:** `Journal` writes `start`, each new entry of `Log`, a `sample` every 2 s and `end`. `Log::told` counts the entries, so that each one is written one time. The file has the mode 600, because it holds file names. If the file cannot be written, the app tells it one time and continues. `QRX_LOG_DIR` gives the folder in tests, so that no test writes to the home folder. The section "A `sample` line" names the fields of a sample. The app writes one last `sample` when it ends, so that sample can come less than 2 s after the one before it.
- **Size of the codes:** `Gauge` computes the width of one square of the other screen in camera pixels. It uses `sizes` and `span` of `decode::Reading`, which `src/optics/AGENTS.md` describes. The small code does not count.
- **Camera facts:** `Gauge::sees` gives the facts of the last 2 s for the system message: the camera pictures each second, the width of one square, the full pictures, the data codes in each picture and the colour layers. Facts older than 4 s are not known. A picture is full if its gray layer gave a large code for each data place that the other side reports. A colour layer counts if one picture gave 2 codes or more in it, because each layer reads the small code too. A gray picture gives 0 layers. In each turn of the loop, `look` gives the session what this side shows and what its camera sees. The small code still changes at most 4 times each second.
- **Font hint:** on the side that receives, while it is linked and reads data codes, the place under the small code says `One square of the other screen is N camera pixels wide.` With N of 4.2 (`FONT_CAN_BE_SMALLER`) or more it adds `The font there can be smaller: more codes fit.` With N below 3.5 (`FONT_IS_SMALL`) it adds `If codes are lost, make the font there larger.` The limit 4.2 is one font step above 3.8, the width that the real run of 2026-12-29 read without loss. The limit 3.5 comes from the simulated camera. At the sender: The person at the sender can change the font. While a side sends and the other side reports the width, the place says after the speed: `One square of this screen is N camera pixels wide there.` It adds `The font here can be smaller: more codes fit.` or `If codes are lost, make the font here larger.` with the same two limits. The width then replaces the font advice that follows from the percent of codes read.
- **Small place:** below 12 rows, the place shows the log, and `h` changes to the files. A log line that is longer than its place continues on the next line, under the text and not under the time.
- **Bar:** each coloured part is a block of its own, and the blocks fill the line. An icon must have the width 1 in `progress::width`. Add a new icon there.

### A `sample` line

Both laptops write the same fields every 2 s, so that the two logs can be compared. Each side writes every field. A field that does not apply is `null`.

| Field | What it holds |
|---|---|
| `at`, `unix` | The seconds since the start of the app, and the clock time. `unix` aligns the logs of two laptops |
| `state`, `look`, `window` | The state of the transfer, what this side sees of the other side, and the size of the window |
| `show` | What this side shows: `version`, `places`, `seat`, `colour`, `fps`, `shifts`, `shown`, `held`, `read_percent`. `shifts` is the count of picture clock shifts |
| `sending`, `receiving` | Each one is `null` or has `bytes`, `of`, `files` and `of_files` |
| `link` | The counts of codes read, by kind: `data`, `system`, `own`, `other_session`, `other_version`, `damaged`, `foreign` |
| `sight` | `reads_system` and `reads_data`: this side reads the small code and a data code. `is_seen`: the other side reads this side |
| `camera` | `pictures`, `size`, `decode_ms`, `codes`, `found`, `read`, `module_px` and `fill` |
| `layers` | The names of the four numbers of `found` and `read` |
| `sees` | What the camera of this side saw of the other screen in the last 2 s: `fps`, `module_px`, `full_percent`, `codes`, `layers`. This side sends these values to the other side |
| `peer` | The newest facts from the other side, or `null` while it is not heard: `show`, `sees` and `data_codes_read` |

- **`found` and `read`:** each has four numbers: the gray picture, then red, green and blue. They include the small code, which each layer reads. `found` above `read` means that a code is seen but is not clear. The colour layers are read for 1 picture in 8 unless they give codes (`decode::Layers`), so their sums grow more slowly than the gray sum. They are the learnt layers if the reader found the colours of a colour code, and else the plain camera channels.
- **Sums:** `pictures`, `decode_ms`, `codes`, `found`, `read` and the counts of `link` are sums since the start of the app. Subtract the sample before to get the numbers of 2 s.
- **`module_px`:** the width of one square of the other screen in camera pixels, over the last 2 s. `fill` is the share of the camera picture that the codes cover, in percent of its width and of its height.
- **`sees`:** `fps` is the camera pictures each second, and `codes` is the data codes of the other side in each picture. `full_percent` is the percent of full pictures, and `layers` counts the colour layers that gave a code. A value that is not known is `null`.
- **`peer`:** it comes from the small code of the other side, so one log shows both sides of a run. `show` has `version`, `places`, `layers`, `fps` and `shifts`. `sees` is what the other camera saw of this screen. `data_codes_read` is the sum of data codes that the other side read, or `null` while it does not read this side. `fps` has steps of 0.5, `module_px` and `codes` have steps of 0.1, and 25.4 is the largest `module_px`.
