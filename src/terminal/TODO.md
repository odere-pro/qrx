---
description: "The open items of the feature terminal."
tags: [todo, terminal]
timestamp: 2026-12-28T19:23:27Z
---

# TODO: terminal

**Bottom line:** 4 open items. Remove an item when it is done.

| Item | Why it is open | Who decides |
|---|---|---|
| The picture clock (`Phase`) has no test with a real camera | Its test uses a model of a drifting camera. The cause of the lost small code in the run of 2026-12-29 is not confirmed | owner |
| The smallest square that a real camera reads is not known | The real run of 2026-12-29 read squares of 3.8 pixels without loss, so the hint limit is 4.2. Make the font of the sender one step smaller at a time during a transfer, and read `module_px` and the codes read for each step from the log | owner |
| The speed rule and the picture clock of 2026-12-29 have no real run | `Tempo` needs two bad windows and tries a faster speed after 12 s. `Phase` uses 1 s and 90 %. Both are tested on models only | owner |
| The texts inside the grid and the facts in the small code have no real run | The first cell of the grid holds the small code and the hints. A model of a camera read each code. The fields `peer` and `sees` of the session log come from tests with two linked binaries only | owner |
