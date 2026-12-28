---
description: "The rules of the sample generator."
tags: [agents, examples]
timestamp: 2026-12-28T19:23:28Z
---

# examples

**Bottom line:** `gen-samples.rs` writes every file in `samples/`, with the same bytes on each run.

## Why

The tests and the demo compare exact bytes. A sample that a person edits by hand is lost at the next run.

## How

1. Change `gen-samples.rs`.
2. Run `make samples`.
3. Run `make check`, because the tests read `samples/`.

- **No agent docs in `samples/`:** the generator clears that folder, and a transfer of all samples would carry the extra file.
- **Synthetic only:** use invented names and `example.com`. The keys in `samples/project/.env` are fake.
