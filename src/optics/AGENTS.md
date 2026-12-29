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
| `palette.rs` | `Palette`: learns the 8 colours of a colour code from the picture and gives each layer as a gray picture. `decode::Layers` uses it in the app |
| `eyes.rs` | `Eyes`: a thread that opens a source, reads the codes and reports them to the app |
| `source.rs` | The picture sources, the `ffmpeg` child process, the interrupt handler and `KeepingPicture` for `--save-picture` |
| `mod.rs` | The module list of the folder |

- **Colours:** the code is fixed black on white with a quiet zone of `QUIET` modules. The terminal theme has no effect.
- **Colour codes:** `ansi_lines_in_colour` draws `LAYERS` codes in one place with the fixed colours 16 to 231 of the 256-colour table. `decode::read_picture` reads the gray picture and each colour channel, and gives each code one time. The corner marks are the same in each layer, so they stay black.
- **Fast read:** `ZxingDecoder::read` first reads without the downscale step of zxing-cpp. It reads again with that step if no code is clear, or if a code is unclear and a clear code has squares of 6 pixels or more. On a test picture of 1920 x 1080 with 7 codes, a clean picture took 2.5 ms against 12.7 ms, and a picture that mixes two screens 19.6 ms against 30.8 ms. Large squares with noise need the downscale step.
- **Colour on demand:** `Layers` reads the colour layers for one picture in 8, and for each picture for 60 pictures after a layer gave a code that the gray picture did not give. Other pictures are read in gray only, and `Reading::in_colour` is false for them. `Eyes` uses `Layers`. `read_picture` still reads the plain channels.
- **Kept colours:** `Layers` learns a `Palette` from the boxes of the gray reading and learns again after 30 colour pictures. If that gives no palette, it keeps the one of before, because the gray picture does not show each colour code. Without this rule the model read 0 of 6 colour codes after the first failed try. With no palette at all, `Layers` reads the plain channels.
- **Picture of a screen:** `one_screen` draws the picture for `--test-screen`. `board::Seat` says if the small code has its own column or takes the first cell of the grid. `on_one_screen` and `on_one_screen_in_colour` draw the own column only, for the tests in `decode.rs` and `eyes.rs`.
- **Colour pictures:** `Eyes` asks `ffmpeg` for `rgb24`. The one-way commands still ask for gray. `read_pnm` reads `P5` and `P6`.
- **Counts of a reading:** `Reading` gives `found` and `read` for the gray picture and for each colour channel, the picture size, and the decode time that `Eyes` measures. The session log keeps their sums.
- **Size of the codes:** `Reading` has `sizes` and `span`. `sizes` gives the count of bytes and the side in pixels of each code of the gray picture. `span` is the box around all codes. The app computes the width of one square of the other screen from them: `src/terminal/AGENTS.md`.
- **Blurred colours:** cameras store colour with less detail than brightness. The test camera in `decode.rs` shows that the red and the blue code are lost first, and that a gray reader still gets the green code.
- **Learnt colours:** `palette::read_in_colour` reads the gray picture first. `places` gives the box of each code that zxing finds, read or not. `Palette::learn` fits the black and the colour that each layer adds from the pixels in these boxes. `Palette::layer` gives one layer as a gray picture for zxing. If the boxes give no palette, it uses the whole picture. It needs no reference patch, no setting of the screen and no setting of the camera. In the app, `Layers` learns a `Palette` from `Reading::boxes`, the boxes of the codes that the gray reading found, so no second scan is necessary. It keeps the palette and learns again every 30 colour pictures. With a palette it reads the three learnt layers. Without one, which is the case for a black and white screen, it reads the plain channels as before. It does not use the whole picture and it does not use `sharper`. On a test picture of 1920 x 1080 with 18 colour codes, the learnt layers took 21.1 ms for each picture against 18.5 ms for the plain channels, measured on a loaded machine.
- **How it learns:** the fit starts from the darkest and the brightest 2 % of the pixels and from the 4 levels of mixing in `GREY_SHARES`. Each start runs `ROUNDS` rounds: the pixels near one of the 8 colours give the next fit by least squares. The start with the smallest `miss` wins. One start alone reads nothing at a leak of 20 % or more.
- **Light, not levels:** the fit uses light, which is the level to the power `GAMMA`. A screen mixes light, so the 8 colours form a box only there.
- **No colour code:** a picture without one gives no palette, and `read_in_colour` returns the gray reading alone.
- **Layer order:** the app does not need the order of the three layers. Do not rely on it at a leak near 50 %.
- **Sharper colour:** `sharper` raises the fine detail of the colour part of a picture and keeps the brightness. It works on the whole picture in up to 8 parallel strips, because the gray picture does not show each colour code. `DETAIL` and `SOFT` fit the camera model, which stores colour at half the detail. No real camera confirms them. With full colour detail it loses blue codes at 3.5 to 5 px, so use it only for a camera that blurs colour. The app does not use it.
- **Camera model:** `Camera` in the tests of `palette.rs` mixes the three primaries, shifts the white, lifts the black, applies two gammas, blurs, halves the colour detail and adds seeded noise. The test `measure` prints the tables: `cargo test --lib palette::tests::measure -- --ignored --nocapture`.
- **Model numbers of 2026-12-29:** with a leak of 30 % or more, the fixed channels of `decode::read_picture` read 0 % of the colour codes at 3 to 6 px. The learnt colours read 100 % from 4 px with half the colour detail, and from 3 px with full colour detail. Black and white needs 3 px. Reference patches read less than the learnt colours at 3.5 and 4 px with half the colour detail. These numbers come from the model, not from a camera.
- **Cost at 1920x1080, best of 15 runs on 2026-12-29:** gray picture 5 ms, zxing on one picture 3 to 6 ms, `places` 3 ms, `learn` 16 ms, one layer 4 ms, `sharper` 26 ms. The three layers run in parallel. The machine was under heavy load. The test `measure` prints the numbers of a machine.
- **ffmpeg:** one child process gives camera, screen and video pictures. It ignores Ctrl-C while it waits for a permission, so the interrupt handler stops it.
- **First picture:** a live source has `FIRST_FRAME_TIMEOUT` to give its first picture.
- **Closing:** `Eyes` stops only its own source once that is open. While it still opens, `Eyes` stops every `ffmpeg` process of the program.
- **Line spacing:** a code that is up to 1.6 times taller than wide is still read. The app thus gives no warning about it.
