---
description: "Draws QR codes, reads them from pictures and opens the camera, screen, image and video sources."
tags: [agents, optics]
timestamp: 2026-12-28T19:23:27Z
---

# optics

**Bottom line:** Draws QR codes, reads them from pictures and opens the camera, screen, image and video sources.

## Why

All pictures come through one trait, `FrameSource`. The receiver thus runs the same code for a camera, a screen, a video and a folder of images.

## How

| File | What it holds |
|---|---|
| `render.rs` | Draws a QR matrix as terminal half-blocks or as an image, and picks a version that fits |
| `decode.rs` | Finds and reads QR codes with zxing-cpp, and says what the camera sees |
| `eyes.rs` | `Eyes`: a thread that opens a source, reads the codes and reports them to the app |
| `source.rs` | The picture sources, the `ffmpeg` child process, the interrupt handler and `KeepingPicture` for `--save-picture` |
| `mod.rs` | The module list of the folder |

- **Colours:** the code is fixed black on white with a quiet zone of `QUIET` modules. The terminal theme has no effect.
- **Colour codes:** `ansi_lines_in_colour` draws `LAYERS` codes in one place with the fixed colours 16 to 231 of the 256-colour table. `decode::read_picture` reads the gray picture and each colour channel, and gives each code one time. The corner marks are the same in each layer, so they stay black.
- **Colour pictures:** `Eyes` asks `ffmpeg` for `rgb24`. The one-way commands still ask for gray. `read_pnm` reads `P5` and `P6`.
- **Counts of a reading:** `Reading` gives `found` and `read` for the gray picture and for each colour channel, the picture size, and the decode time that `Eyes` measures. The session log keeps their sums.
- **Size of the codes:** `Reading` has `sizes` and `span`. `sizes` gives the count of bytes and the side in pixels of each code of the gray picture. `span` is the box around all codes. The app computes the width of one square of the other screen from them: `src/terminal/AGENTS.md`.
- **Blurred colours:** cameras store colour with less detail than brightness. The test camera in `decode.rs` shows that the red and the blue code are lost first, and that a gray reader still gets the green code.
- **ffmpeg:** one child process gives camera, screen and video pictures. It ignores Ctrl-C while it waits for a permission, so the interrupt handler stops it.
- **First picture:** a live source has `FIRST_FRAME_TIMEOUT` to give its first picture.
- **Closing:** `Eyes` stops only its own source once that is open. While it still opens, `Eyes` stops every `ffmpeg` process of the program.
- **Line spacing:** a code that is up to 1.6 times taller than wide is still read. The app thus gives no warning about it.
