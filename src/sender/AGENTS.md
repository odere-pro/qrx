---
description: "Shows a transfer as QR frames in the terminal, or writes the frames to images."
tags: [agents, sender]
timestamp: 2026-12-28T19:23:27Z
---

# sender

**Bottom line:** Shows a transfer as QR frames in the terminal, or writes the frames to images.

## Why

The sender gets no answer from the receiver. It repeats new packets until a person stops it.

## How

| File | What it holds |
|---|---|
| `send.rs` | Frame maker, live loop, frame dump and terminal restore |
| `mod.rs` | The module list of the folder |

- **Version:** `auto` picks the largest QR version that fits the window, up to `AUTO_VERSION_MAX`.
- **Resend:** `send --resend` shows only new repair packets. A new packet replaces any lost packet.
- **Terminal:** the sender restores the terminal in every case, also after a signal.
