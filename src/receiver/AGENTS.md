---
description: "Collects packets from pictures, checks the hash and writes the files."
tags: [agents, receiver]
timestamp: 2026-12-28T19:23:27Z
---

# receiver

**Bottom line:** Collects packets from pictures, checks the hash and writes the files.

## Why

The receiver treats the sender as untrusted. No received file reaches the output folder before its SHA-256 matches.

## How

| File | What it holds |
|---|---|
| `recv.rs` | The receive loop, the state of up to four transfers and the result |
| `resend.rs` | The resend code: what the receiver still needs |
| `resume.rs` | The private file with the packets of an unfinished transfer |
| `mod.rs` | The module list of the folder |

- **Several transfers:** the receiver collects up to `MAX_SESSIONS` transfers side by side and follows one of them.
- **Resume:** the packets of a stopped transfer stay in one private file. The next run sends them through the normal frame parser. `--no-resume` turns this off.
- **Damaged transfer:** a live transfer that fails its hash check is collected again, up to `MOST_DAMAGED` times in total.
- **No sender identity:** the channel has no authentication. A crafted frame can spoil a transfer, and the hash check then refuses it.
