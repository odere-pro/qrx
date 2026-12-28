---
description: "The engine for transfers in both directions between two screens and two cameras."
tags: [agents, two_way]
timestamp: 2026-12-28T19:54:51Z
---

# two_way

**Bottom line:** The engine for transfers in both directions between two screens and two cameras. No command uses it yet.

## Why

Each side shows one code for data and one for system messages. The sender then knows what the other side read, and the receiver chooses its files.

## How

| File | What it holds |
|---|---|
| `link.rs` | `Link`, the state of both directions: offers, answers, batches, repeats, pause and stop. It opens no camera and writes no file |
| `offer.rs` | The file list of the sender, its comparison with a folder, the choice of the receiver and the batches |
| `inbox.rs` | `Inbox`: checks one batch against the list and the choice, then saves it file by file |
| `mod.rs` | The module list of the folder |

- **Reasons:** the skill file `.claude/skills/qrx-develop/references/decisions.md` has the design of the engine.
- **Clock:** the caller gives the time to `Link`. A test thus needs no wait.
- **Silence:** after `SILENCE` without a system message, the sender shows only idle codes.
- **Saving:** a batch with a file that was not chosen is refused before a file is written.
- **Tests:** unit tests in each module, and `tests/link.rs` with two engines and a faulty channel.
