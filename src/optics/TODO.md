---
description: "The open items of the feature optics."
tags: [todo, optics]
timestamp: 2026-12-28T19:23:27Z
---

# TODO: optics

**Bottom line:** 9 open items. Remove an item when it is done.

| Item | Why it is open | Who decides |
|---|---|---|
| The camera of the second machine decoded nothing | The cause is not known. Do the first camera check of `docs/live-test.md` with `--save-picture` | owner |
| The screen device on macOS 27 gave no picture | The run needs the Screen Recording permission in a regular terminal app | owner |
| `--source iphone` has no test with a real iPhone | Options C and D of `docs/live-test.md` need the hardware | owner |
| Colour codes are not confirmed with a real camera | Two real runs on 2026-12-29 had 18 colour tries, and no try gave more data than black and white. In the second run, one square was 3.8 camera pixels wide. The owner evaluates colour after a few more real runs. Each run must give: True Tone on or off, the width of one square, and the codes read in each layer during a colour try. `decisions.md` has the numbers. The test camera in `decode.rs` is a model | owner |
| The `v4l2` camera path on Linux has never run | No Linux machine with a camera was used | owner |
| The learnt colours are not confirmed with a real camera | Each number comes from the camera model in `palette.rs`, and the app test uses an exact picture. A real run must show `camera.read` of red and blue above the count of pictures during a colour try. `sharper` is not used in the app: try it only if a real camera reads no colour at squares below 4 pixels | owner |
| `sharper` costs 26 ms for each picture | Only a camera that blurs colour needs it, and the app does not use it. Decide after the first real colour picture, then sharpen less of the picture or drop the step | owner |
| `Palette::learn` on a whole picture has no test with a room around the screen | The model shows the screen only. Objects with colour can pull the fit | owner |
| `Layers` has no palette if the first colour pictures show no colour code in gray | It then reads the plain channels until one gray reading finds a colour code. `palette::read_in_colour` learns from the whole picture in that case, which has no test with a room around the screen | owner |
