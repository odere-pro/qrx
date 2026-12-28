---
description: "The open items of the source tree."
tags: [todo, src]
timestamp: 2026-12-28T19:23:28Z
---

# TODO: src

**Bottom line:** 1 open item. Remove an item when it is done.

| Item | Why it is open | Who decides |
|---|---|---|
| The feature folders import each other in cycles | `payload` and `two_way` need `human_bytes` from `send`. `protocol` needs `State` from `control`. `terminal` and `two_way` import each other. `source` restores the terminal through `send` and `control`. A move of these functions changes code, not only folders | owner |
