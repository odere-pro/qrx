---
name: qrx-develop
description: Continue the development of qrx with the current state, the decisions of the owner and the next steps. Use before changing qrx code, when asked what is next, what is done or why something works as it does, and for any work on the two-way link, the two codes on one screen, the frame format, the receiver safety rules, or the removal of the one-way commands.
---

# Develop qrx

`AGENTS.md` has the rules and the commands, and `src/AGENTS.md` has the map of the modules. This skill has the state and the next steps. Read `references/decisions.md` before you change a design.

## State

| Part | State |
|---|---|
| Two-way app: `qrx` and `qrx <paths>`, modules `session`, `log`, `app`, `board`, `checklist`, `eyes` | Works in tests with two linked binaries and real QR pictures, without a camera |
| Two-way engine: modules `link`, `offer`, `inbox` | Works in memory and in the app |
| One-way `send` and `recv` | Works in tests with stored frames, a simulated camera and a pseudo-terminal |
| A real camera and a real screen | On 2026-12-29 one file of 27.25 MB arrived complete at 32 KB/s on average, and the app saved it after the SHA-256 matched. Black and white codes gave 40 KB/s on average. Colour codes are not confirmed: the camera read no red and no blue code, and True Tone was probably on. No transfer is compared with `verify`. `references/decisions.md` has the numbers |

This table can be old. Check `git log` and the code before you repeat it.

Each run of the app leaves a log file in `~/.qrx/logs`. Read the newest one for the real numbers of a transfer before you change the speed rule or the colour reader.

- **Two logs:** the log of each laptop stays on that laptop. Both write the same lines. `peer` in a `sample` line holds the facts of the other laptop, so one log is enough for most questions. To compare two logs, align them with `unix`.
- **Fields:** `src/terminal/AGENTS.md`, section "A `sample` line", names each field.
- **Slow or broken run:** the `qrx-camera-check` skill, section "Read the session log", gives the cause for each pattern.

## Next steps, in this order

1. Get one real two-way transfer in each direction, and compare each result with `qrx verify`. Test colour again: the receiver now learns the colours from the picture, and no real camera has confirmed it. Use `docs/live-test.md`, section "Two laptops, linked", and the `qrx-camera-check` skill.
2. Remove `send`, `recv`, `selftest`, the resend code and the iPhone camera. Do not start before step 1 works. Move each safety test to the new engine first. Keep `sim` and `verify`.
3. Use the feedback for speed. The frame rate, the colour and the picture clock follow it now (`tempo.rs`), and they use what the other camera reports (`peer.sees`). The count and the size of the codes do not: the app only gives a hint about the font. `references/decisions.md`, section "Two-way app", has the reason.
4. Update `README.md`, `docs/live-test.md` and these skills. After step 2, `use-qrx` has wrong commands until you change it.

## Two-way screen

- The system code is at the top left and never moves. A side that sends fills its window with data codes (`board::Grid`).
- There are two arrangements (`board::Seat`). The system code has a column of its own, or it takes the first cell of a grid that covers the full width. The app keeps the one with more bytes in each picture. `src/terminal/AGENTS.md` has the rules and the test that prints the numbers.
- The system code changes at most 4 times each second. A side with no answer to follow shows 5 pictures each second. `src/terminal/AGENTS.md` has both rules and the picture clock.
- `board::smallest_window` gives the size: 104 x 32 for version 10, and 124 x 42 for version 15.
- All new files are accepted without a question. With `--ask`, a person chooses: new files are ticked. The same files show "already here". Different files show "replace?" and are not ticked.
- A pause and a stop act on both sides.
- "in progress" is shown only while the two sides are linked. Before that, the bar says "not connected".
- The bar at the bottom is one line: the state, the link checks until the two sides are connected, the progress and the time. The hints and the keys are under the system code, or to the right of it in a large first cell. The files are below the codes, beside them, in the rest of the first cell or in the column under the system code, and every list scrolls. The log is below the files, and `h` gives it their space. Show no fact twice.
- To see both screens without a camera, run `QRX_SHOW=1 cargo test --test app`. Then read `qrx-screens.txt` in the temporary folder.

## Finish a change

1. Add a test that fails without the change.
2. For a safety rule, break the rule once and see its test fail.
3. Run `/check`.
4. If a command, an option or a message changed, update `README.md`, `docs/live-test.md` and the `use-qrx` skill in the same change.
