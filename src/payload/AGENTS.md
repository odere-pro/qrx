---
description: "Packs files into one payload, splits it into packets and unpacks it safely."
tags: [agents, payload]
timestamp: 2026-12-28T19:23:26Z
---

# payload

**Bottom line:** Packs files into one payload, splits it into packets and unpacks it safely.

## Why

The channel loses frames, and the receiver cannot trust the sender. This folder holds the byte formats and the checks that both sides share.

## How

| File | What it holds |
|---|---|
| `bundle.rs` | Packs paths to tar, and unpacks a tar with a check of every path |
| `fountain.rs` | The RaptorQ packet stream and the assembler |
| `protocol.rs` | The one-way and two-way frame formats, the payload envelope, the metadata and the size limits |
| `mod.rs` | The module list of the folder |

- **Frame layout:** `PROTOCOL_VERSION` is in the first byte of each frame, next to `MAGIC`. Increase it when the layout changes. `LINK_VERSION` does the same for the two-way codes. The README part *How it works* describes the layout.
- **Two-way data code:** it has `DATA_OVERHEAD` fixed bytes. It holds the object length, not the RaptorQ transmission info. `fountain::oti_for` gives that info from the length and the symbol length, for the sender and for the reader. `classify` gives `Damaged` for a length that has no valid info.
- **Object length:** it has 34 bits: 4 bytes and the 2 spare bits of the type byte. `MAX_OBJECT_BYTES` is its limit, above `transfer_limit` of the largest bundle.
- **Facts in the system message:** `Shows` tells what a side shows, and `Sees` tells what its camera sees of the other side. A field of `None` is not known, and its byte is `0xFF`. A value that is too large becomes the largest value. The README part *How it works* has each byte.
- **Text that looks like a system message:** UTF-8 text can start with the byte of `SYSTEM_CODE`. `classify` gives `Damaged` for it only if it has `SYSTEM_LEN` bytes, and `Foreign` if not.
- **Unpacking:** a bundle goes to a staging folder first. The files move into place only when every entry is written. Links are never followed.
- **Limits:** `DEFAULT_MAX_BYTES`, `MAX_BUNDLE_BYTES` and `MAX_PACKETS` limit a transfer. The size check runs before a large allocation.
- **Block order:** each round uses a random block order. With a fixed order, a regular loss pattern can starve one block.
