---
description: "The decisions of the owner, the design reasons and what real hardware showed."
tags: [reference, skills]
timestamp: 2026-12-28T19:54:51Z
---

# Decisions and findings

Why qrx works as it does. Change a row only if the owner agrees or a test proves it wrong.

## Decisions of the owner

| Decision | Date |
|---|---|
| No comments in the code | 2026-12-22 |
| Resume is on by default | 2026-12-28 |
| Each terminal shows two codes at once, one for data and one for system messages. The one-way mode goes away, so a machine without a camera can no longer send | 2026-12-28 |
| The app detects by itself which code is which | 2026-12-28 |
| System messages only, no typed chat | 2026-12-28 |
| The receiver skips files that it has, and chooses from the others | 2026-12-28 |
| No iPhone camera in the two-way version | 2026-12-28 |
| The app does not change the brightness of the codes. The owner uses the brightness keys of the Mac. macOS gives no manual camera exposure | 2026-12-29 |
| A sender fills its window with data codes, and the frame rate follows the codes that arrive each second, 5 to 30 pictures/s. The system code stays at the top left, so that the link holds if a part of the screen is out of view | 2026-12-29 |
| The fastest settings are the default: three codes in one place in red, green and blue, with a change to black and white if less than 36 % is read. The frame layout does not change, and an older receiver still reads the green code | 2026-12-29 |
| Colour codes stay the default for now, after the first real run read no red and no blue code. The owner wants a new test with True Tone off | 2026-12-29 |
| Colour is evaluated after a few more real runs, not after the second run. Until then it stays the default | 2026-12-29 |
| The app keeps a log file for each session in `~/.qrx/logs`, with numbers for each 2 s, so that an agent can read what happened in a real run. The owner asked for it | 2026-12-29 |
| Both laptops write the same log lines, so that the two logs can be compared | 2026-12-29 |
| The receiver accepts all new files without a question. `--ask` gives the choice. An existing file is never replaced without `--ask` | 2026-12-29 |
| The two-way app is built before a real camera transfer works. Its first screen is the camera check | 2026-12-28 |
| The app closes itself after 10 minutes with nothing to do after a transfer. An app stayed open for 10 hours after the end, with the camera on and a log of 15.8 MB | 2026-12-29 |

## Design

| Decision | Reason |
|---|---|
| zxing-cpp decodes the codes | The Rust library `rqrr` read 0 of 10 version 20 codes after a rotation of 2 degrees or a resize to 0.6x. zxing-cpp read all of them |
| `ffmpeg` reads the camera, the screen and videos | One input path for all, and no camera library to build |
| RaptorQ fountain code | Any set of slightly more packets than the minimum gives the data back |
| Random block order in each round | A fixed order let a regular loss starve one block |
| Debug assertions are off for dependencies | `raptorq` needs over 4 minutes for 4 MB with them |
| Fixed black on white | The terminal theme has no effect |
| `auto` stops at version 15 | A large window gave version 40, which no camera test supports |
| Transfer id from the hash of the payload | A restarted sender continues the same transfer |

## Two-way engine

- The type of a code is in its first byte, and the checksum is checked first. A damaged code never counts as the other type.
- A session number in each code separates the own screen, the other side and a third screen.
- The sender waits for `saved` before the next batch. One system message can then describe one object only.
- An answer can arrive before the system message that belongs to it. The engine accepts it, because it proves that the batch arrived.
- The engine numbers each list. Without the number, a second offer of the same files looks like the first one.
- After 3 seconds without a system message, the sender shows only idle codes. It then loses no packets while a camera is covered.
- A damaged file is asked for again, up to 3 times. After that, both sides show it as failed.
- An existing file counts as "same" only if its content and executable bit are equal and its permissions are not wider.
- A data code holds the object length, not the RaptorQ transmission info. Both sides compute the info with one function, so a code has 22 fixed bytes, not 30, and a hostile code cannot choose odd RaptorQ parameters.
- Each system message also tells what a side shows and what its camera sees. The small code stays at version 5, where 29 bytes are free. One log thus shows both sides, and the sender gets the font hint. The speed rule, the colour rule and the picture clock use these facts only to do less: no speed above the camera rate, no clock move while the pictures are whole, and colour off one window sooner. Only tests with a model confirm the three limits, not a real camera.

## Two-way app

| Decision | Reason |
|---|---|
| Version 10 at 5 codes each second by default | Two codes share one picture, so each one is smaller. Raise one value at a time |
| The status of each file comes from the engine, not from the screen | Both sides then use the same facts, and a test needs no terminal |
| The receiver finds the current batch with `List::batches` | The sender uses the same function, so no new field in a code is necessary |
| Kept packets are removed only after a transfer without a failed file | An unfinished transfer can then continue after any number of stops |
| The app shows the size that it needs and waits | An exit would make the person start again after each change of the window |
| The grid does not follow the square width that the other camera reports (`peer.sees.module_px`). The app gives the font hint only. The owner agreed on 2026-12-29 | On the camera model, QR versions 8, 14 and 20 all read at 2.6 pixels for one square and none reads at 2.2, so another version or count gains nothing. The font sets the square size, and a terminal cannot draw a square smaller than half a cell. The real run read squares of 3.9 pixels. The test `the_smallest_square_that_the_camera_model_reads_is_the_same_for_each_qr_version` holds the model numbers |
| No rule uses `peer.sees.codes` | It is the same fact as `held` of the report, which the speed rule already follows |
| The small code takes the first cell of a full-width grid if that gives more bytes | 7 codes then fit where 6 did. The small code stays at the top left |
| A column of 19 rows under the small code counts as a place for the files and the log | The grid can then use the full height. A window of 240 x 52 holds 4.5 KB in each colour picture, not 3.6 KB |
| One bad window does not slow the pictures, and a worse speed is tried again after 12 s | In the real run of 2026-12-29, 28 slow stretches of about 60 s followed short losses and cost 5 % of the codes |
| The colour channels are read for 1 picture in 8 unless they give codes | A black and white transfer then uses 1 thread for most pictures, not 4 |
| The receiver learns the 8 colours of a colour code from each picture and separates the layers with them | The colours then need no setting of the screen or the camera. On the camera model, the plain channels read 0 % at a leak of 0.3 between the channels, and the learnt layers read 96 to 100 % from squares of 3.5 pixels. No real camera has confirmed it |
| A stop signal closes the app as `q` does, and a side that sees no other side for the idle time closes | The other side is told, the camera stops and the log gets its last line |

## Known and accepted

- Nothing is encrypted, and the channel has no authentication.
- One crafted frame with a copied transfer id can spoil a one-way transfer. The hash check then refuses it.
- Links that point outside the output folder are created as links, and never written through.
- Git does not store the empty folder `samples/project/assets/empty`. Run `make samples` once on a new clone.

## What real hardware showed

- On 2026-12-29, the first complete real transfer ran between two laptops of 16 inches. One file of 27.25 MB arrived in 859 s after the link, 32 KB/s on average. The app saved the file after the SHA-256 matched. The result is not compared with `qrx verify`.
  - **Source:** the numbers come from the session log of the receiving laptop only. The camera gave 30 pictures each second at 1920x1080, and one picture was read in about 10 ms.
  - **Black and white:** the camera read 6 of 6 data codes in a picture (98 %). This gave 40 KB/s on average and 50 KB/s in the best stretches. This was 74 % of the time.
  - **Colour:** the sender tried colour 12 times, which was 11 % of the time. The camera read no red and no blue data code, and at most 2 of 6 green ones. 5 of the 10 losses of the link came during a colour try or right after it. The sending laptop probably had True Tone on (the owner said so afterwards), so the colour result is not final.
  - **Small code lost:** in three stretches of 14 to 22 s, the camera read the six large codes in each picture but not the small code. The large codes did not change then, and the small code changed with each picture. Likely cause, not confirmed: the sender showed 30 pictures each second and the camera takes 30. The two clocks drift, so each camera picture mixes two screen pictures.
  - **No code:** in one stretch of 43 s, the camera saw no code at all. The cause is not known.
- On 2026-12-29, a second real transfer ran: 1,767 entries of 277.76 MB arrived in 5,869 s after the link, 48 KB/s on average. The app saved each file after its SHA-256 matched. The result is not compared with `qrx verify`.
  - **Source:** the numbers come from the session log of the receiving laptop only. What the sender did is inferred from that log and from the code.
  - **Codes:** the sender showed 6 codes of version 11 with 288 bytes of file data each. One square was 3.8 camera pixels wide, and the codes covered 45 % of the width and 49 % of the height of the camera picture. In clean pictures the camera read every code.
  - **Time:** 48 % of the time gave 30 pictures each second with all 6 codes read, which is 57 KB/s. If all the time were like that, the gain is 16 %.
  - **Speed fallback:** 22 times the receiver read 4.8 codes for each picture for about 60 s, 21 % of the time. This fits a sender at 24 pictures each second. Likely cause, not confirmed: `Tempo` compares the slower speed with the rate of the bad window, and then blocks 30 for 60 s.
  - **Slow decoder:** an unreadable picture took 29 ms on average and up to 129 ms, and a clean one 7.6 ms. For 167 s, clean pictures also took 30 ms. The cause of that is not known. The camera gave fewer than 27 pictures each second for 10 % of the time.
  - **Colour:** 6 tries of 8 to 10 s gave no data code. All four layers read the same codes at all other times.
  - **After the end:** the app stayed open for 10 hours with the camera on, and the log grew to 15.8 MB. The idle limit of `src/terminal/AGENTS.md` stops this.
- On 2026-12-28, a second machine ran `recv --source camera:0` three times. The camera gave about 29 pictures each second at 1920x1080, and `decoded` stayed at 0. The cause is not known. `--save-picture` was added for this.
- The screen capture of the first machine gave no picture within 15 seconds. A missing Screen Recording permission looks like that. It ran in the terminal of a desktop app, not in Terminal or iTerm.
- While `ffmpeg` waits for a permission, only a kill signal stops it.
- On 2026-12-29, the colour build ran between two laptops of 16 inches. The link dropped every 10 to 20 s until the distance of the screens was right. Then the other side read 60 to 70 % of the codes, and the sender did not show colour codes all the time. The speed was not recorded, and no camera picture of colour codes is analysed yet.
- On 2026-12-29, a real transfer ran at 1.2 KB/s with one code of version 10 at 5 pictures/s. This is the most that these settings give, so the cameras read almost every code.
- On 2026-12-29, two laptops linked with their cameras. The sender had read 2,921 codes, and the list of 540 entries arrived. In a dark room, no code was read at full brightness. It worked after each screen was 3 to 4 steps darker.
- `ffmpeg` must run with `-fps_mode passthrough`. Without it, it can repeat one macOS picture thousands of times. This comes from its code, not from a live run.
