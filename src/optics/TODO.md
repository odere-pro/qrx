---
description: "The open items of the feature optics."
tags: [todo, optics]
timestamp: 2026-12-28T19:23:27Z
---

# TODO: optics

**Bottom line:** 5 open items. Remove an item when it is done.

| Item | Why it is open | Who decides |
|---|---|---|
| The camera of the second machine decoded nothing | The cause is not known. Do the first camera check of `docs/live-test.md` with `--save-picture` | owner |
| The screen device on macOS 27 gave no picture | The run needs the Screen Recording permission in a regular terminal app | owner |
| `--source iphone` has no test with a real iPhone | Options C and D of `docs/live-test.md` need the hardware | owner |
| Colour codes are not confirmed with a real camera | The first real run, on 2026-12-29, read no red and no blue code. The sending laptop probably had True Tone on, so the result is not final. Test again with True Tone off. The test camera in `decode.rs` is a model | owner |
| The `v4l2` camera path on Linux has never run | No Linux machine with a camera was used | owner |
