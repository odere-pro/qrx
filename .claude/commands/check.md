---
description: Run the linter and every test, then report the result
---

Check the whole project. Change no files.

1. Run `cargo clippy --all-targets`. Any warning counts as a failure.
2. Run `make check`. Allow up to 10 minutes, because a first build is slow.
3. Report in a few lines: warnings, passed and failed counts for the unit, synthetic and end-to-end tests, and any test that printed `SKIPPED` with its reason.

If something fails, quote the failing test and its message, and name the likely cause with file and line. Do not fix it unless the user asks.
