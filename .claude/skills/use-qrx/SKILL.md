---
name: use-qrx
description: Help a person send or receive files with the qrx app, which moves files between two screens as animated QR codes with no network. Use when someone wants to send, receive, move or copy files with qrx, asks which qrx command or option to use, wants to install qrx, reads frames from images or a video, wants to resume or resend a stopped transfer, or pastes qrx output and asks what it means.
---

# Use qrx

One machine shows QR codes in its terminal. The other machine reads them with a camera and writes the files.

## Who runs what

| Command | Who | Why |
|---|---|---|
| `qrx`, `qrx send`, `qrx selftest`, `qrx recv` with a camera | The user, in Terminal or iTerm | They need a visible window and a macOS permission |
| `qrx recv` with `images:` or `video:`, `qrx sim`, `qrx verify`, `qrx send --frames-out` | You can run them | They need no window and no camera |
| `make build` | You can run it | |
| `make install` | You, if the user asks to install | It writes to `~/.local/bin` |

Give the user one command in each code block. Never answer a macOS permission prompt for them.

## Before a transfer

1. Check for the binary: `target/release/qrx --version`. If it is missing, run `make build`.
2. Ask which machine sends, unless it is clear.
3. If the files are private, say that nothing is encrypted. Any camera that sees the screen can read them.
4. For more than about 5 MB, say how long it takes. Version 15 at 10 fps shows 4.8 KB each second at most, so 5 MB needs about 18 minutes.
5. If this is the first real camera transfer on these machines, use the `qrx-camera-check` skill.

## Commands to give

Use `qrx` if it is installed, or else `target/release/qrx`.

| The user wants to | Command |
|---|---|
| Be guided step by step | `qrx` |
| Send files or folders | `qrx send <paths>` |
| Send with settings that a camera reads easily | `qrx send <paths> --qr-version 10 --fps 5` |
| Send the output of a command | `tar c notes \| qrx send - --name notes.tar` |
| Receive with a camera | `qrx recv -o <folder>` |
| See the cameras | `qrx recv --list-cameras` |
| Receive from a video of the screen | `qrx recv -o <folder> --source video:<file>` |
| Compare the result with the original | `qrx verify <original> <received>` |

- Quote each path that has a space.
- The window of the sender must be large enough. Version 10 needs 61 x 32, and version 15 needs 81 x 42. `stty size` prints rows, then columns.
- Space pauses and `q` stops. A pause on one side does not reach the other side.
- The receiver stops by itself. The sender does not know when to stop, so the user stops it with `q`.

For any other option, read the `send` and `recv` tables in `README.md`. Do not guess an option.

## If a transfer stops

- Run the same `recv` command again. It continues from the packets that it has.
- To send only the missing part, add the printed code to the same `send` command: `--resend <code>`.
- If the files changed, send everything again without the code.

## Read the result

| Exit code of `recv` | Meaning | Next step |
|---|---|---|
| `0` | Received, and the hash is correct | Offer `qrx verify` if the original is here |
| `1` | Error | Read the message. Suggest `--force` only if the user wants to replace the old files |
| `2` | The source ended too early | Record for longer, or run it again |
| `3` | Time is up | Run it again to continue |
| `130` | The user stopped it | Run it again to continue |

If `decoded` stays at 0 or is much lower than `frames`, use the `qrx-camera-check` skill. For any other message, search `docs/live-test.md`, section "Troubleshooting".

## Do not

- Do not say that a real camera transfer works on a machine until the user shows a result.
- Do not add `--force` by yourself. It replaces files.
- Do not read or repeat the content of the files that the user sends.
