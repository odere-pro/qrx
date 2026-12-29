---
name: qrx-camera-check
description: Guide a person through the first real camera transfer with qrx on two laptops, and find out why a camera reads no code. Use when the user wants to test qrx on two machines or with a real camera, pastes receiver lines such as "frames 212 | decoded 0", says the camera sees nothing or the transfer is slow or stuck, or sends a picture from --save-picture.
---

# Check the camera

Goal: one real two-way transfer in each direction, at version 10 and then at version 15.

Start with the app. Its first screen shows if each camera reads the other screen. Use the one-way steps below only to find the side that fails.

The user runs every step in Terminal or iTerm. You read the output. The full procedure and its results table are in `docs/live-test.md`, section "First camera check".

## Steps with the app

1. Ask the user to run `make install` from the same commit on both machines.
2. Give this command for both machines, with a new number for each run:

   ```bash
   qrx -o ~/qrx-link-1 --save-picture ~/qrx-link-1.png
   ```

3. After a run on this machine, read the newest file in `~/.qrx/logs` first. Use the section "Read the session log" below. Its `log` lines have each loss of the link with its time.
4. Ask for the bar at the bottom of each screen. It shows `● connected`, or the three checks `camera`, `this side reads` and `other side reads`. Ask also for the text under the small code.

| Checks with a tick | Meaning | Next step |
|---|---|---|
| None | The camera did not open | Read the message. The user allows Camera, then restarts the terminal app |
| Only the camera | The camera finds no clear code | In a dark room, lower the brightness of both screens by 3 to 4 steps. Turn the laptops face to face, then read the saved picture |
| `camera` and `this side reads` | The other camera does not read this screen | Work on the other side: distance, brightness, angle |
| `● connected` | Both directions work | The user presses `s` and sends a small folder |

5. After a success, send in the other direction. Then ask the user to enlarge the window or to make the font smaller. The text under the small code says how much the other side reads. If the log says `now black and white`, the camera did not separate the colours: make the font of the sender larger. The receiver learns the colours from the picture, so turn off Night Shift and True Tone only as the last try.

## Read the session log

Use this for a slow or broken run of the app. Both laptops write the same lines, and the log of each laptop stays on that laptop. One log is enough for most questions: `peer` in a `sample` line holds what the other laptop shows and what its camera sees of this screen. For more, ask the user for the file of the other laptop, then align the lines with `unix`.

In a `sample` line, `show` is what this laptop shows, and `camera` is what its camera reads from the other screen. The counts of `camera` are sums: subtract the sample before. `src/terminal/AGENTS.md`, section "A `sample` line", names each field. The file holds file names: do not copy them into a document.

| In the `sample` lines | Meaning | Next step |
|---|---|---|
| `show.read_percent` is low, and `camera.read` of red and blue is near `camera.pictures` | Colour is not read. Each layer reads the small code, so only that code is read in red and blue | The user makes the font of the sender larger until `sees.module_px` is 4 or more, or runs `qrx --no-colour`. The receiver learns the colours from the picture, so True Tone and Night Shift are the last things to try |
| `sight.reads_system` is `false` while `camera.read[0]` is high | The small code is lost | The user changes the distance until both codes are sharp |
| `camera.found` is 0, or does not rise | No code is in view | Turn the laptops face to face, then read the saved picture |
| `camera.module_px` is 5 or more | The font of the other side can be smaller | The user makes the font there smaller, so that more codes fit |
| `peer.sees.module_px` is 5 or more | The font of this side can be smaller | The user makes the font here smaller, so that more codes fit |
| `peer.sees.full_percent` is low while `peer.sees.fps` is normal | The other camera takes its pictures while this screen changes | Wait: the picture clock moves. If it stays low, use a lower `--fps` |
| `show.shifts` rises all the time | Codes are lost for another reason than the picture clock, and `peer.sees.full_percent` is below 90 or not known | Check the other rows |

The limit of 5 for `module_px` comes from the simulated camera. No real camera has confirmed it.

## One-way steps

1. Ask the user to build the same branch on both machines with `make build`.
2. Give the sender command:

   ```bash
   target/release/qrx send samples/docs --qr-version 10 --fps 5
   ```

3. Give the receiver command, with a new number for each run:

   ```bash
   target/release/qrx recv -o ~/qrx-test-1 --save-picture ~/qrx-test-1.png
   ```

4. Ask for the last lines of the receiver.
5. After a success, ask the user to change the roles of the machines. Then use version 15.

## Read the live line

| What you see | Meaning | Next step |
|---|---|---|
| `decoded` close to `frames` | The picture is good | Raise the version or the frame rate, one at a time |
| `decoded` well below `frames`, but rising | Some codes are lost | Lower `--fps`, then the version |
| `decoded` rises, `packets` does not | An old or other transfer is in view | Restart the receiver |
| `decoded 0`, "no QR code in view" | The camera does not find the code | Ask for the picture |
| `decoded 0`, "cannot be read" | The code is found but is not clear | Ask for the picture |
| "not from qrx" or "frame version" | Another code, or another build | Remove the code, or build the same branch on both |
| "gave no picture within 15 s" | macOS waits for a permission | The user allows Camera, then restarts the terminal app |

## Read the saved picture

Ask the user to check what else is in view before they share it. Open only the path that they give you. Describe the code, not the people or the room.

| In the picture | Tell the user to |
|---|---|
| A white area with no detail | Lower the brightness of the sending screen |
| A code that is not sharp | Change the distance until it is sharp |
| A small or cut code | Move closer, or turn the laptop |
| A reflection on the code | Change the angle or the light |
| Gaps between the lines of the code | Set the line spacing of the terminal to 1.0 |
| A code that is taller than wide, without gaps | Nothing. The decoder reads it |
| A sharp and complete code | Nothing. The fault is in the decoder: keep the picture and use it as a test case |

Change one thing in each run. After 3 runs with no progress, stop and tell the user what you know and what is still open.

## Record the result

Add each result of the app to the table in `docs/live-test.md`, section "Two laptops, linked". Add each one-way result to the table in section "First camera check". Write only what the user showed you. When both directions work, tell the user that the one-way commands can be removed, and see the `qrx-develop` skill.
