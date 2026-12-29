---
name: use-qrx
description: Help a person send or receive files with the qrx app, which moves files between two screens as animated QR codes with no network. Use when someone wants to send, receive, move or copy files with qrx, asks which qrx command or option to use, wants to install qrx, reads frames from images or a video, wants to resume or resend a stopped transfer, or pastes qrx output and asks what it means.
---

# Use qrx

Two laptops face each other. Each one runs `qrx`, shows a small system code and one or more large data codes, and reads the codes of the other one. They link first, then they send only the files that the other side needs.

Give the two-way app first. Give `send` and `recv` only if one machine has no camera, or for images and videos.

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
2. Both machines need the same build and a camera. Ask which machine sends only for the one-way commands.
3. If the files are private, say that nothing is encrypted. Any camera that sees the screen can read them.
4. For more than about 5 MB, say how long it takes. The speed depends on the window of the sender: `README.md`, "Speed", has the table. One real run, on 2026-12-29, gave 32 KB each second on average for 27.25 MB. At that speed, 5 MB needs about 3 minutes. The defaults are the fastest settings: colour codes, a full window and up to 30 pictures each second. No real camera has confirmed the colour codes or a higher speed.
5. If this is the first real camera transfer on these machines, use the `qrx-camera-check` skill.

## Commands to give

Use `qrx` if it is installed, or else `target/release/qrx`.

| The user wants to | Command |
|---|---|
| Link two laptops, then send in both directions | `qrx` on both |
| Link and offer files at once | `qrx <paths>` on one, `qrx` on the other |
| Save into another folder | `qrx -o <folder>` |
| Quit when everything is sent | `qrx --once` |
| Keep the app open after a transfer | `qrx --idle 0`. Without it, the app closes after 10 minutes with nothing to do and no key, and says `nothing to do for 10 min: the app closed` |
| Choose the files that arrive, or replace different files | `qrx --ask` on the receiving side |
| Send faster | A full-screen window and a smaller font on the sending side. The app then shows more codes. The sending side says under the small code `One square of this screen is N camera pixels wide there.`, and the receiving side says the same number about the other screen. With N of 4.2 or more, the font of the sender can be smaller. With N below 3.5, make it larger if codes are lost. A real run read squares of 3.8 pixels without loss. The smallest width that a real camera reads is not known |
| Send black and white codes only | `qrx --no-colour` |
| Keep no log file of the session | `qrx --no-log`. Without it, the app writes one file in `~/.qrx/logs` and prints its path at the end |
| Refuse a set of files over a size | `qrx --max-size 500M`. Without it, there is no limit |
| Set the speed by hand | `qrx --fps 10 --codes 1` |
| Send files or folders in one direction | `qrx send <paths>` |
| Send with settings that a camera reads easily | `qrx send <paths> --qr-version 10 --fps 5` |
| Send the output of a command | `tar c notes \| qrx send - --name notes.tar` |
| Receive with a camera | `qrx recv -o <folder>` |
| See the cameras | `qrx recv --list-cameras` |
| Receive from a video of the screen | `qrx recv -o <folder> --source video:<file>` |
| Compare the result with the original | `qrx verify <original> <received>` |

- Quote each path that has a space.
- In the app: `s` sends files, Space pauses both sides, `q` stops both sides or quits, and `r` tries the camera again. The arrow keys and Page Up or Page Down scroll the file list, and `f` follows the transfer again. `h` hides the files, so that the log gets the space.
- All files that are missing on the other side are sent without a question. An existing file is never replaced without `--ask`.
- In a dark room, full brightness is too much for the camera. The user lowers both screens by 3 to 4 steps with the keyboard.
- `● other side chooses` means that the other side runs with `--ask` or an older version. A person must press Enter there.
- `○ not connected` means that no file is sent yet. Both cameras must read the other screen first.
- The window of the app must be at least 104 x 32 for version 10, or 124 x 42 for version 15.
- If the shell opens a folder named `qrx` and does not start the app, run `rehash` or open a new terminal window.
- The window of `qrx send` must be large enough. Version 10 needs 61 x 32, and version 15 needs 81 x 42. `stty size` prints rows, then columns.
- In `send` and `recv`, a pause on one side does not reach the other side. The receiver stops by itself. The sender does not know when to stop, so the user stops it with `q`.

For any other option, read the option tables in `README.md`. Do not guess an option.

## If a transfer stops

- In the app: run the same command again on both sides. Saved files show "already here", and the packets of the open batch are kept.
- With `recv`: run the same command again. It continues from the packets that it has.
- To send only the missing part, add the printed code to the same `send` command: `--resend <code>`.
- If the files changed, send everything again without the code.

## Read the result

The app shows a status for each file. `README.md`, section "Link two laptops", explains each word.

| Exit code of `qrx` | Meaning | Next step |
|---|---|---|
| `0` | Finished | Offer `qrx verify` if the original is here |
| `1` | An error, or a file failed | Read the message and the names below it |
| `2` | The other side stopped first, or it was not seen for the idle time (10 minutes) | Run it again on both sides to continue |
| `130` | The user stopped it | Run it again on both sides to continue |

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
- Do not use the hidden options `--source` and `--test-screen` of `qrx` for a person. They are for tests.
- Do not read or repeat the content of the files that the user sends.
