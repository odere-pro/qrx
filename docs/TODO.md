---
description: "The open items of the docs folder."
tags: [todo, docs]
timestamp: 2026-12-28T19:23:28Z
---

# TODO: docs

**Bottom line:** 9 open items. Remove an item when it is done.

The items "Live test 1" to "Live test 8" are the plan for the first real run of link version 3. Do them in this order.

| Item | Why it is open | Who decides |
|---|---|---|
| The speed grid in `live-test.md` is empty | It needs a real camera at several QR versions and frame rates | owner |
| Live test 1: run one real transfer in each direction with the build of link version 3 on both laptops | No run of this build has a log. On 2026-12-29 at 23:18 the folder `~/.qrx/logs` of the first laptop held only the logs of the older build | owner |
| Live test 2: bring the log of each laptop to one machine | Each laptop keeps its own log in `~/.qrx/logs`. The field `unix` aligns the two. The logs hold file names, so do not copy them into a document | owner |
| Live test 3: measure the speed in KB/s and the lost codes from the logs | The run of 2026-12-29 gave 48 KB/s. `.claude/skills/qrx-develop/references/decisions.md` has the gain that each change must show | owner |
| Live test 4: count the slow stretches of `Tempo` and the shifts of `Phase` | The older run had 28 slow stretches that cost 5.2 % of the codes. The result closes two items of `src/terminal/TODO.md` | owner |
| Live test 5: make the font of the sender one step smaller at a time, and read `module_px` and the codes read for each step | The smallest square that the camera reads is not known. The sender shows the width of its squares | owner |
| Live test 6: check colour during a colour try | `camera.read` for red and blue must grow by more than one code for each picture. The result closes two items of `src/optics/TODO.md` | owner |
| Live test 7: compare each received set of files with `qrx verify` | No real transfer is compared with `verify` yet | owner |
| Live test 8: write the numbers to `decisions.md` and to the speed grid, and remove each closed item from the three `TODO.md` files | A claim about real hardware changes only after a real run | owner |
