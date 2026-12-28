---
description: "The map and the rules of the three test files."
tags: [agents, tests]
timestamp: 2026-12-28T19:23:28Z
---

# tests

**Bottom line:** `synthetic.rs` and `link.rs` test transfers in memory, and `e2e.rs` tests the real binary.

## Why

Unit tests in each module check hard logic. These three files check what a user sees: the files, the messages and the exit codes.

## How

| File | What it holds |
|---|---|
| `synthetic.rs` | Pack, frame sequence, faulty channel, read back and compare, all in memory |
| `link.rs` | Two two-way engines and a faulty channel, all in memory |
| `e2e.rs` | The binary with the clean, lossy and camera channels, video, a pseudo-terminal, interrupts and refusals |

- **Unit tests:** they sit in a `tests` module at the end of each source file, not here.
- **Missing tools:** some tests need `ffmpeg` or `script`. Without the tool, a test prints `SKIPPED` and passes. Report each skipped test.
- **No hardware:** no test opens a real camera or a real screen.
