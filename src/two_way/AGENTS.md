---
description: "The engine for transfers in both directions between two screens and two cameras."
tags: [agents, two_way]
timestamp: 2026-12-28T19:54:51Z
---

# two_way

**Bottom line:** The engine for transfers in both directions between two screens and two cameras. The app in `src/terminal/app.rs` uses it.

## Why

Each side shows one code for data and one for system messages. The sender then knows what the other side read, and the receiver chooses its files.

## How

| File | What it holds |
|---|---|
| `link.rs` | `Link`, the state of both directions: offers, answers, batches, repeats, pause and stop. It opens no camera and writes no file |
| `offer.rs` | The file list of the sender, its comparison with a folder, the choice of the receiver and the batches |
| `inbox.rs` | `Inbox`: checks one batch against the list and the choice, then saves it file by file |
| `log.rs` | `Log`: the lines with their times. `Pace`: the speed and the time left |
| `session.rs` | `Session`: one side of a transfer. It joins `Link`, `Offer` and `Inbox`, remembers the choice, keeps packets, and gives a `Pane` with the status of each file |
| `mod.rs` | The module list of the folder |

- **Reasons:** the skill file `.claude/skills/qrx-develop/references/decisions.md` has the design of the engine.
- **Clock:** the caller gives the time to `Link`. A test thus needs no wait.
- **Silence:** after `SILENCE` without a system message, the sender shows only idle codes.
- **Saving:** a batch with a file that was not chosen is refused before a file is written.
- **Status:** `Link` gives the status of each file. `Session` adds `Changed` and `Unfinished`, and keeps the last list on the screen after the end.
- **Several codes:** `Link::data_codes` gives the next packets for one picture, or the same waiting code for each place while no file data may leave.
- **Size limit:** `max_bytes` limits the sum of the file sizes of a list. The app passes `u64::MAX` unless the person gives `--max-size`. One batch is still limited by `MAX_BUNDLE_BYTES` and `MAX_PACKETS`. `Link::progress` gives what was shown and what the other side has. It gives 0 until the other side reports the object, so a sender notices codes that are never read.
- **Symbol size:** `symbol_size_for` gives every byte of the code that is not in `DATA_OVERHEAD`. It does not round to 8 bytes. RaptorQ then uses the alignment 1, at the same speed: 4 MB took 0.046 s with symbols of 288 bytes and 0.049 s with 299.
- **Facts:** the app gives `Link::set_facts` what this side shows and what its camera sees, and each system message holds them. `Link::peer_facts` gives the facts of the other side while it is heard. It gives no camera facts while the other side does not read this side.
- **Log:** `Session::follow` compares each step with the one before it and writes the log. The words are here, and `board.rs` gives the colours.
- **Choice:** if the sender restarts with the same list, `Session` gives the same answer again and does not ask.
- **Kept packets:** `Session` stores the packets of the open batch with `resume::PacketFile`. `Link::restore` gives them back after a restart. A transfer without a failed file removes all kept files that start with the data code of this or an older two-way version, from `FIRST_LINK_VERSION` on.
- **No room for files:** if the folder cannot be written, `Session` refuses the whole list and shows an error.
- **Tests:** unit tests in each module, `tests/link.rs` with two engines, and `tests/session.rs` with two sessions.
