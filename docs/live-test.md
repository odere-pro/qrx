---
description: "The steps to run a real transfer and to check the result."
tags: [runbook, docs]
timestamp: 2026-12-23T10:20:03Z
---

# Live test guide

How to run a real transfer and check the result. If you have two laptops, start with [two laptops, linked](#two-laptops-linked).

The one-way commands have five ways to test, from least to most equipment:

| Option | Needs | Uses a camera |
|---|---|---|
| [Self-test](#self-test-one-command) | one Mac, one terminal | no |
| [A. Screen capture](#a-one-machine-screen-capture) | one Mac, two terminal windows | no |
| [B. Screen recording file](#b-one-machine-screen-recording-file) | one Mac | no |
| [C. iPhone as the camera](#c-one-mac-with-an-iphone-as-the-camera) | one Mac and an iPhone | yes |
| [D. Two machines](#d-two-machines) | two computers, one with a camera | yes |

The self-test, A and B prove the whole chain on a perfect picture. C and D measure what a real camera achieves.

> **Status.** The pipeline is tested without hardware (`make check`), including the live sender's terminal output and video-file input. The self-test's own logic is tested with stored frames in place of the screen. None of the options below has been run against a real camera or screen capture yet. If a step does not behave as written, see [Troubleshooting](#troubleshooting).

## Before you start

Build the binary:

```bash
make build
```

Check the tools are in place:

```bash
ffmpeg -version
```

```bash
make check
```

`ffmpeg` is needed on the receiving side only. `make check` runs every test and takes about 3 minutes.

Terminal settings on the sending side:

- **No gaps between the lines of the code.** If you see gaps, set the line spacing to 1.0. A code that is only taller than wide is not a problem.
- **Dark or light theme, either works.** The code is drawn in fixed black on white.
- **Window size sets the code size.** A smaller font or a larger window fits a larger QR version.

Check the window is big enough before you start. This prints rows, then columns:

```bash
stty size
```

| QR version | Columns | Rows | Bytes per frame |
|---|---:|---:|---:|
| 6 | 45 | 24 | 104 |
| 10 | 61 | 32 | 240 |
| 15 | 81 | 42 | 488 |
| 20 | 101 | 52 | 832 |
| 25 | 121 | 62 | 1 248 |
| 30 | 141 | 72 | 1 704 |
| 40 | 181 | 92 | 2 928 |

The commands below use `V=15`, a safe start for a camera, which needs 81 x 42. A default 80 x 24 window fits only version 6. If you cannot enlarge the window, leave `V=` out: the sender then picks the largest version that fits, up to 15.

On a new clone, run `make samples` once. Git does not store the empty folder in `samples/project`, and `verify` needs it.

## Two laptops, linked

This is the test of the two-way app. It also shows if each camera can read the other screen.

1. Install the same commit on both laptops with `make install`.
2. In Terminal or iTerm, make the window at least 104 x 32 characters. If you see gaps between the lines of a code, set the line spacing to 1.0.
3. Put the laptops face to face. Both codes of a screen must be in the picture of the other camera.
4. On both laptops, run:

   ```bash
   qrx -o ~/qrx-link-1
   ```

5. If macOS asks for the **Camera** permission, allow it. Then restart the terminal app and run the command again.
6. Wait for `● connected` in the bar at the bottom of each screen. If it does not come, do what the text under the small code says. In a dark room, lower the brightness of both screens by 3 to 4 steps.
7. On one laptop, press `s` and give a small folder, for example `samples/docs`. The transfer starts by itself.
8. Wait for `finished` on both screens. Then send a folder in the other direction.
9. Cover one camera for 5 seconds during a transfer. The transfer must continue by itself.
10. Press Space on each side. Both screens must show `paused`, then `in progress`.
11. Press `q` during a transfer. Run step 4 again on both sides and send the same folder. The saved files must show `already here`.
12. Compare the result:

    ```bash
    qrx verify samples/docs ~/qrx-link-1/docs
    ```

| Run | Connected on both sides | Result of `verify` |
|---|---|---|
| Version 10, first direction | | |
| Version 10, other direction | | |
| Version 15 at 10 fps, first direction | | |
| Version 15 at 10 fps, other direction | | |

On 2026-12-29, one file of 27.25 MB arrived at 32 KB/s on average, and the app saved it after the SHA-256 matched. That run is not compared with `verify`, so the table stays empty. `.claude/skills/qrx-develop/references/decisions.md` has the numbers.

Each run writes a log file in `~/.qrx/logs` and prints its path at the end. Both laptops write the same lines, with what each side shows and reads for each 2 s. The [Session log](../README.md#link-two-laptops) bullet of the README describes a line.

If only the camera has a tick, stop and run `qrx --save-picture ~/qrx-link.png`. Then read the picture as in the [first camera check](#first-camera-check).

## First camera check

This check shows if the camera of each laptop can read the screen of the other one. It uses the one-way commands, so it helps to find the side that fails. Earlier runs on a second machine decoded nothing.

1. Build the same branch on both machines with `make build`.
2. Put the laptops face to face. The code must fill most of the camera picture.
3. On the sending machine, open a window of at least 61 x 32 characters and run:

   ```bash
   target/release/qrx send samples/docs --qr-version 10 --fps 5
   ```

4. On the receiving machine, run this command. If a menu appears, choose the laptop camera.

   ```bash
   target/release/qrx recv -o ~/qrx-test-1 --save-picture ~/qrx-test-1.png
   ```

5. If macOS asks for the **Camera** permission, allow it. Then restart the terminal app and run the command again.
6. Wait for the `received` line, or stop with `q` after 30 seconds.
7. Compare the result:

   ```bash
   target/release/qrx verify samples/docs ~/qrx-test-1/docs
   ```

8. Change the roles of the two machines and repeat steps 3 to 7.
9. If version 10 works in both directions, repeat all runs with `--qr-version 15` and a window of 81 x 42.

Use a new number in `qrx-test-1` for each run. The receiver never replaces files or a picture from an earlier run.

| Run | `frames` | `decoded` | Result |
|---|---|---|---|
| Version 10, first direction | | | |
| Version 10, roles changed | | | |
| Version 15, first direction | | | |
| Version 15, roles changed | | | |

If `decoded` stays at 0, open the saved picture:

| In the picture | What to do |
|---|---|
| The code is a white area with no detail | Lower the brightness of the sending screen. |
| The code is not sharp | Move the laptops apart or closer until it is sharp. |
| The code is small or cut off | Move or turn the laptops until the code fills most of the picture. |
| A bright reflection covers the code | Change the angle of the screen or the light in the room. |
| The code is sharp and complete | Keep the picture. The problem is then in the decoder. |

> [!warning]
> Check the picture before you share it. It shows everything in front of the camera.

## Pick a sample

Each `make` command below takes `S=<sample>`, a path inside `samples/`, or `S=all` for the whole folder.

| `S=` | Contents | Payload | Frames at v20 | Time at 10 fps |
|---|---|---:|---:|---:|
| `project` | small repo with `.claude`, `.env`, `.github` | 1.8 KB | 3 | under 1 s |
| `pdfs` | two PDFs | 4.9 KB | 6 | under 1 s |
| `docs` | Markdown, DOCX, CSV, JSON, YAML | 9.7 KB | 12 | 1 s |
| `archives` | ZIP and tar.gz | 46.2 KB | 57 | 6 s |
| `images` | PNG, JPEG, SVG, GIF | 87.5 KB | 108 | 11 s |
| `edge/random-256k.bin` | random bytes | 256.7 KB | 316 | 32 s |
| `all` | everything | 406.4 KB | 501 | 50 s |

Times are the minimum, on a channel that loses nothing. Start with `docs` to see it work. Use `edge/random-256k.bin` or `all` to measure speed: they run long enough for a steady figure.

## Self-test, one command

The sender draws the code in this terminal, the same program reads the screen, and when everything has arrived it stops and compares what it read with the files on disk. No second window, and it works in a small one: an 80 x 24 terminal uses QR version 6.

```bash
make selftest S=docs FPS=8
```

Keep the terminal fully visible on the main display until it finishes. The status line under the code shows the reader's progress, for example `read 41/96 packets`. `q` stops early.

The first time, macOS asks to allow **Screen & System Audio Recording** for the app the terminal runs in. Allow it, quit and reopen that app, and run the command again. If no prompt appears, the command gives up after 15 seconds and says so; add the app by hand under System Settings > Privacy & Security > Screen & System Audio Recording.

The result:

```
self-test PASS  docs: 7 entries, 37.0 KB, read back identical
  shown  v6-L, 104 B/frame at 8 fps (0.8 KB/s on screen); 131 frames, 96 needed
  read   camera:6 (3456x2234): 402 pictures, 371 with a valid frame, 96 of 96 packets
  speed  12.4 s, 0.8 KB/s
```

| Line | Meaning |
|---|---|
| `PASS` | every path, size, SHA-256 and permission read back matches the files sent, dot files included |
| `shown` | QR version, data per frame, frame rate, frames drawn and the minimum a reader needs |
| `read` | the capture device and its picture size, pictures taken, pictures holding a valid frame, packets collected |
| `speed` | time from the first frame read to the last, and payload bytes per second |

On failure the first line says why (`timeout`, `stopped`, or which entries differ) and a `hint` line says what to try.

Options, all optional:

| Variable | Meaning | Default |
|---|---|---|
| `S=` | sample to send, or `all` | `project` |
| `V=` | QR version | largest that fits the window, up to 15 |
| `FPS=` | frames per second | 10 |
| `SCREEN=camera:N` | read another device: a second display, or a camera pointed at the screen | the main display |

To test your own files, or for JSON output, call the binary:

```bash
target/release/qrx selftest ~/work/my-folder notes.pdf --fps 8 --json
```

Exit codes: `0` pass, `1` differences or an error, `2` stopped or incomplete, `3` timeout. Add `--keep <dir>` to keep the files read back; it refuses names that already exist there.

## A. One machine, screen capture

The receiver reads the screen itself, so there is no camera and no focus or glare to deal with.

1. Find the screen device number:

   ```bash
   target/release/qrx recv --list-cameras
   ```

   Look for `Capture screen 0` and note the number in front of it, for example `[6]`.

2. Open two terminal windows or tabs. The sender's must stay fully visible on screen for the whole transfer. The receiver's does not need to be visible, as long as it does not cover the code.

3. In the first window, start the sender:

   ```bash
   make live-send S=docs V=15 FPS=8
   ```

4. In the second window, start the receiver with the number from step 1:

   ```bash
   make live-recv S=docs SRC=camera:6
   ```

5. The first time, macOS asks to allow **Screen & System Audio Recording** for the app the terminal runs in. Allow it, quit and reopen that app, and repeat steps 3 and 4. If no prompt appears, the receiver gives up after 15 seconds with `camera 6 gave no picture`; add the app by hand under System Settings > Privacy & Security > Screen & System Audio Recording.

6. The receiver stops by itself and prints `PASS`. Stop the sender with `q`.

## B. One machine, screen recording file

No live capture and no permission for the terminal: record the screen to a file, then feed the file to the receiver.

1. Start the sender:

   ```bash
   make live-send S=docs V=15 FPS=8
   ```

2. Press `Cmd+Shift+5`, choose **Record Selected Portion**, drag the frame around the code, and record. For `docs` at these settings 10 seconds is plenty; in general record for twice the time shown in the sender's status line.

3. Stop the recording from the menu bar and stop the sender with `q`. The recording lands on the Desktop as a `.mov` file.

4. Receive from the file and verify:

   ```bash
   target/release/qrx recv -o out/live --source "video:$HOME/Desktop/<recording name>.mov"
   ```

   ```bash
   target/release/qrx verify samples/docs out/live/docs
   ```

The same works for a phone video of the screen: record, move the file to the computer, and pass it as `video:<file>`.

## C. One Mac with an iPhone as the camera

Continuity Camera makes the iPhone a camera of the Mac, so a single Mac can film its own screen. The two-way version will not have this option.

1. Put the iPhone on a stand facing the Mac's screen, about 30–40 cm away, with the sender's window filling most of the picture.

2. Check that the Mac sees the iPhone:

   ```bash
   target/release/qrx recv --list-cameras
   ```

   Look for a name with `iPhone` in it, for example `[1] iPhone Camera`. You do not need the number.

3. Start the sender in one terminal window:

   ```bash
   make live-send S=docs V=15 FPS=8
   ```

4. Start the receiver in another:

   ```bash
   make live-recv S=docs SRC=iphone
   ```

5. The first time, macOS asks to allow **Camera** for the terminal app. Allow it, restart the terminal app, and repeat.

## D. Two machines

Both machines need this repository built, so the receiver can compare against its own copy of the sample.

1. On the sending machine:

   ```bash
   make live-send S=docs V=15 FPS=8
   ```

2. Point the receiving machine's camera at the sender's screen. Fill the picture with the code, keep it sharp, avoid reflections. Raise the sender's screen brightness.

3. On the receiving machine:

   ```bash
   make live-recv S=docs
   ```

   The receiver shows a menu if it finds several cameras. To skip the menu, add `SRC=iphone` or `SRC=camera:N`. `target/release/qrx recv --list-cameras` shows the numbers.

4. The receiver stops by itself and prints `PASS`. Stop the sender with `q`.

To send your own files instead of a sample, call the binary directly and compare with `verify` afterwards if both sides have the original:

```bash
target/release/qrx send ~/work/my-folder notes.pdf
```

```bash
target/release/qrx recv -o received/ --source iphone
```

A run that you stop with `q` or Ctrl-C continues when you run the same command again. Do not use `make live-recv` for this. It deletes its output folder first.

These features need the new version on one or both machines:

| Feature | Receiver | Sender |
|---|---|---|
| Bar, speed, time left, what the camera sees | new | any |
| `--source iphone` | new | any |
| Resume while the sender keeps running | new | any |
| Resume after the sender restarts | new | new |
| Status of each file | new | new |
| Resend code (from `recv`, then `send --resend`) | new | new |

## Reading the output

The sender's status lines, under the code:

```
in progress | [###########-------------------]  38% | 2 of 6 files shown | about 2 s left
space pauses | q stops
v15-L 488 B/frame x 8 fps = 3.8 KB/s | 9.7 KB in 21 frames (~3 s) | frame 8
```

After one pass, the first line changes:

```
in progress | 6 files shown | repair frames follow (3.0x)
```

A list of the files follows if the window has free rows under the code.

| Part | Meaning |
|---|---|
| `2 of 6 files shown` | files that were on the screen in full; the sender cannot know what the receiver read |
| `repair frames follow (3.0x)` | every file was shown; frames shown so far, as a multiple of the minimum |
| `v15-L` | QR version and error-correction level in use |
| `488 B/frame x 8 fps = 3.8 KB/s` | data per frame, frame rate, and the rate on screen |
| `9.7 KB in 21 frames (~3 s)` | payload size, frames a receiver needs at minimum, time for one pass |
| `frame 8` | frames shown so far |

The receiver while running:

```
in progress | [####################----------]  66% | 3.3 KB/s | about 3 s left
frames 62 | decoded 55 | packets 14/21 | 2 s
space pauses | q stops
4 of 6 files received; gaps fill in when the transfer completes
```

`damaged N` after `decoded` counts the frames that failed their checksum. The receiver drops them, and repair frames replace them.

A list of the files follows, with `waiting`, a percentage or `received` for each one.

| Part | Meaning |
|---|---|
| `3.3 KB/s`, `about 3 s left` | speed of new packets over the last 10 seconds, and the time left at that speed |
| `frames` | pictures taken from the camera |
| `decoded` | pictures in which a valid qrx frame was read |
| `packets 14/21` | distinct useful packets held, of those needed |

`decoded` close to `frames` means the picture is good. `decoded` far below `frames` means the code is too dense, out of focus, too small in the picture, or changing too fast. Many pictures show the same frame, so `decoded` is normally several times larger than `packets`.

The result:

```
received docs (7 entries, 37888 bytes) into out/live
76 of 88 frames decoded, 21 of 21 packets; 2.9 s, 3.3 KB/s
sha256 5f1c…
PASS  6 entries identical
```

`KB/s` is payload bytes divided by the time from the first decoded frame to completion. `PASS` comes from `verify`: every path, size, SHA-256 and executable bit matches the local sample, dot files included. `FAIL` lists each missing, extra or changed entry.

## Measuring speed

Use a sample long enough to give a steady figure, and change one setting at a time:

```bash
make live-send S=edge/random-256k.bin V=15 FPS=8
```

```bash
make live-recv S=edge/random-256k.bin
```

A grid to fill in, KB/s as reported by the receiver:

| | 5 fps | 10 fps | 15 fps | 20 fps | 30 fps |
|---|---|---|---|---|---|
| **v10** | | | | | |
| **v15** | | | | | |
| **v20** | | | | | |
| **v25** | | | | | |
| **v30** | | | | | |

What to expect:

- **Screen capture (A, B)** should come close to the sender's on-screen rate at any setting the terminal can draw.
- **A camera (C, D)** reads low versions at high frame rates and high versions at low frame rates. The best rate is usually somewhere in the middle.
- **Above half the camera's frame rate**, some frames are never seen. That costs time, never correctness.
- **A version that does not decode at all** gives `decoded 0`. Go down five versions and try again.

For a machine-readable record, run the receiver directly:

```bash
target/release/qrx recv -o out/live --force --json --timeout 300 > result.json
```

`--force` replaces the files that an earlier run left in `out/live`.

`result.json` holds `kb_per_s`, `seconds`, `frames_seen`, `frames_decoded`, `packets_unique`, `packets_needed` and the SHA-256.

## Troubleshooting

These messages come from the two-way app:

| What you see | Likely cause | What to do |
|---|---|---|
| `Start qrx on the other laptop. Point this camera at its two codes.` | The camera works, but it finds no code | Turn the laptops face to face. Check that the right camera is in use, or pass `--camera N`. |
| `Turn this screen to the other camera.` | This side reads the other one, but not the reverse | Turn this laptop, or change the brightness of its screen: raise it in a bright room, and lower it in a dark room. |
| `The small code is read, the large code is not.` | A large code is not completely in view, or its squares are too small | Move the laptops until the whole screen is in view, or make the font larger. |
| `The other side reads N %` with a low N | The pictures change too fast, or the squares are too small | Wait: the app changes the speed by itself. A low number at 20 pictures/s or more is normal. If the speed is 10 or less, make the font larger. |
| `One square of this screen is N camera pixels wide there.` | The other camera measured the squares of this screen | Follow the line after it. `The font here can be smaller` gives more codes and more speed. `make the font here larger` helps if codes are lost. |
| `N % of the colour codes are read, now black and white` | Colour codes are not read. The camera does not separate the colours, or the other laptop has an older build | Install the same build on both laptops. Make the font of the sender larger: on the camera model, colour needs squares of 3.5 to 4 camera pixels. The receiver learns the colours from the picture, so True Tone and Night Shift are the last things to try. The app tries colour again later. |
| `✗ connection lost` every few seconds | The distance is wrong, so a code is not sharp | Change the distance until both codes are sharp. With this build the small code stays 250 ms, so a short loss does not break the link. |
| `The other side runs another qrx version or qrx send.` | The builds are different, or the other side runs a one-way command | Run `qrx` from the same commit on both sides. |
| `✗ camera` | macOS holds the camera back, or another app uses it | Read the message below it. Correct the cause and press `r`. |
| `N different files are here already and were kept` | qrx never replaces a file by itself | Run `qrx --ask` and tick the files, or use another folder. |
| `nothing new for 10 s` in the log | The camera reads no new code | Move the laptops closer. In a dark room, lower the brightness of both screens. |
| `● other side chooses` | The other side runs with `--ask`, or runs an older version | Press Enter on the other laptop. |
| A side stays `in progress` and nothing moves | The other side left without a goodbye, or a camera is covered | Start the other side again. The transfer continues. |

These messages come from the one-way commands:

| What you see | Likely cause | What to do |
|---|---|---|
| `camera N gave no picture within 15 s` | macOS is holding the device back until permission is given | In System Settings > Privacy & Security, allow Screen & System Audio Recording (screen device) or Camera for the app the terminal runs in. Quit and reopen that app. |
| `cannot open camera N` | wrong number, or no permission | Run `recv --list-cameras`. Allow Camera (or Screen & System Audio Recording) for the terminal app in System Settings > Privacy & Security, then restart the terminal app. |
| Receiver prints nothing after `opening camera N` | macOS has not answered the device request yet | Wait: it gives up after 15 seconds with advice. Ctrl-C stops it at once and stops its `ffmpeg` too. |
| `ffmpeg is not installed` | ffmpeg missing on the receiver | `brew install ffmpeg` |
| `no QR code in view` | The camera does not find a code, or the picture is too blurred to show one | Check that the right camera is in use. Point it at the code and fill the picture with it. |
| `a QR code is in view but cannot be read` | code too dense, too small or out of focus | Lower `V` by 5. Move closer so the code fills the picture. Check focus and glare. Set terminal line spacing to 1.0. |
| `a QR code is in view, but it is not from qrx` | The camera sees another code | Remove the other code from the picture. |
| `uses qrx frame version N` | The two machines have different versions | Update and rebuild qrx on both machines. |
| `no new packet for N s` | The picture was lost, or the sender repeats packets that are already here | Read the rest of the line. After a resume, wait for the sender to pass the packets that you have. |
| `no iPhone camera found` | The Mac does not see the iPhone | Unlock the iPhone and keep it near the Mac. Turn on Continuity Camera in the settings of the iPhone. |
| `going on without keeping packets` | The packet file is a link, is open to other users, or is in use | Read the reason in the message. Delete that file or use another output folder. |
| `decoded` rises, `packets` stuck | receiver is seeing an old or different transfer | Restart the receiver. It also follows a restarted sender by itself after 15 new frames. |
| `decoded` stays at 0 | the picture is too bright, out of focus, or the code is too small in it | Add `--save-picture <file.png>` to `recv`. Open the file and look at the code. |
| `decoded` much lower than `frames` | frames change faster than the camera can read | Lower `FPS`, or lower `V`. |
| Stripes or gaps through the code | terminal line spacing above 1.0 | Set it to 1.0 in the terminal's settings. |
| Self-test: `no code yet in N pictures` and N keeps rising | the terminal is not on the captured display, or is covered | Move the terminal to the main display and keep it uncovered, or pass `SCREEN=camera:N` for the display it is on. Enlarge the font if the code is tiny. |
| `QR version N needs a WxH terminal` | window too small | The message names the largest version that fits. Use it, leave `V=` out, or enlarge the window or shrink the font. |
| `terminal too small` after resizing | window shrank during a transfer | Enlarge it again; the transfer continues. |
| Receiver never finishes on a large transfer | too few frames getting through | Check `decoded` is rising. Leave the sender running; it repeats forever. If you stop it, run the same command again to continue. |
| `the transfer arrived damaged` | The packets did not give the right hash | Wait. The receiver collects the transfer again, up to 3 times in total. |
| `FAIL` from `verify` | the two machines have different samples | Run `make samples` on both. A transfer with a wrong hash is never written, so `FAIL` means the reference differs. |
| `the resend code belongs to another transfer` | A file, the order of the paths or an option such as `--no-compress` is not the same as in the first run | Send everything again without `--resend`. |
| `a resend needs the QR version of the first run` | The window is smaller than in the first run | Enlarge the window or shrink the font. |
| `incomplete: source ended` (video file) | recording too short | Record for longer: at least twice the pass time in the sender's status line. |
| `FAILED: docs already exists in out/live` | An earlier run left its files in the output folder | Remove the folder, pick another with `-o`, or pass `--force` to replace them |
| `... already holds N images` | `--frames-out` or `sim` would mix new frames with old ones | Delete that folder, or name another one |
| `refused: transfer of ... bytes is over the ...-byte limit` | The transfer is larger than the receiver accepts | Pass `--max-size`, for example `--max-size 1G` |

## Checking without any hardware

Run the same round trip through a simulated camera:

```bash
make demo S=docs PROFILE=camera
```

The self-test with stored frames in place of the screen (replace both paths as you like):

```bash
target/release/qrx send samples/docs --qr-version 6 --frames-out out/frames
```

```bash
target/release/qrx selftest samples/docs --source images:out/frames
```

The frame sequence in memory, across every sample, QR version and channel fault, and two linked engines that send in both directions:

```bash
make synthetic
```

Everything:

```bash
make check
```
