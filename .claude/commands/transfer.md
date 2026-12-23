---
description: Send a file or folder through a simulated camera and compare the result
argument-hint: <file or folder>
---

Send this path through qrx without a camera and check that it arrives unchanged: $ARGUMENTS

1. If no path is given, use `samples/docs`. If the path does not exist, say so and stop.
2. Check its size with `du -sh`. Above 2 MB, tell the user that every frame becomes an image, so it can be slow and use a lot of disk space, and ask before going on.
3. Run `make build`.
4. Run the block below from the project root with the path in `SENT`. Quote the path, since it may contain spaces.

```sh
SENT="$(realpath "<path>")"
rm -rf out/transfer
target/release/qrx send "$SENT" --frames-out out/transfer/frames --px 8 --overhead 1.6 &&
target/release/qrx sim out/transfer/frames out/transfer/seen --profile camera &&
target/release/qrx recv -o out/transfer/received --source images:out/transfer/seen --timeout 300 &&
target/release/qrx verify "$SENT" "out/transfer/received/$(basename "$SENT")"
```

5. Report `PASS` or `FAIL`, the number of entries, the payload size and how many frames were decoded. On failure, name the step that failed and quote its message.
6. Remove `out/transfer`, since it holds a copy of the user's files. On failure, ask first.

This proves the pipeline, not a real camera or a real speed. Say so in the report.
