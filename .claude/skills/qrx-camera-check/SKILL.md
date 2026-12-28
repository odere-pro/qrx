---
name: qrx-camera-check
description: Guide a person through the first real camera transfer with qrx on two laptops, and find out why a camera reads no code. Use when the user wants to test qrx on two machines or with a real camera, pastes receiver lines such as "frames 212 | decoded 0", says the camera sees nothing or the transfer is slow or stuck, or sends a picture from --save-picture.
---

# Check the camera

Goal: one real transfer in each direction, at version 10 and then at version 15. The two-way version waits for this result.

The user runs every step in Terminal or iTerm. You read the output. The full procedure and its results table are in `docs/live-test.md`, section "First camera check".

## Steps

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
| Lines through the code | Set the line spacing of the terminal to 1.0 |
| A sharp and complete code | Nothing. The fault is in the decoder: keep the picture and use it as a test case |

Change one thing in each run. After 3 runs with no progress, stop and tell the user what you know and what is still open.

## Record the result

Add each result to the table in `docs/live-test.md`, section "First camera check": the run, `frames`, `decoded` and the result. Write only what the user showed you. When both directions work, tell the user that the two-way terminal app can start, and see the `qrx-develop` skill.
