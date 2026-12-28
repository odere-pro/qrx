---
description: "Tests a transfer without a camera and compares the result with the source."
tags: [agents, checks]
timestamp: 2026-12-28T19:23:28Z
---

# checks

**Bottom line:** Tests a transfer without a camera and compares the result with the source.

## Why

A real camera is not available to a test or to an agent. These modules prove the pipeline without one.

## How

| File | What it holds |
|---|---|
| `sim.rs` | The simulated channel with the profiles `clean`, `lossy` and `camera` |
| `verify.rs` | The comparison of two file trees |
| `selftest.rs` | The self-test in one terminal: send, read the screen, compare |
| `mod.rs` | The module list of the folder |

- **Limit of the proof:** a simulated camera proves the pipeline. It does not prove a real camera or a real speed.
- **Self-test:** it reads the real screen, on macOS only. An agent does not start it.
