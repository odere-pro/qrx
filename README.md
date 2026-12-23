# qrx

Screen-to-screen file transfer over animated QR codes. One machine shows QR frames in its terminal, another reads them with a camera. No network, no cable.

```
sender:    files, folders -> tar -> zstd -> RaptorQ packets -> QR frames in the terminal
receiver:  camera / images / video -> QR decode -> RaptorQ -> SHA-256 check -> unpack
```

## Speed

This does not beat WiFi. One QR frame holds 0.1–2.9 KB and a camera reads 10–30 frames a second.

| QR version | Terminal size needed | Bytes per frame | At 10 fps | At 20 fps |
|---|---|---:|---:|---:|
| 10 | 61 x 32 | 240 | 2.3 KB/s | 4.7 KB/s |
| 20 | 101 x 52 | 832 | 8.1 KB/s | 16.3 KB/s |
| 30 | 141 x 72 | 1 704 | 16.6 KB/s | 33.3 KB/s |
| 40 | 181 x 92 | 2 928 | 28.6 KB/s | 57.2 KB/s |

WiFi moves 10–100+ MB/s. Both `send` and `recv` print the rate they actually achieved, so you can measure your own setup.

## Requirements

- Rust 1.88 or newer.
- A C++ compiler and CMake, to build the bundled zxing-cpp QR decoder.
- `ffmpeg` on `PATH` on the receiving machine, for camera and video input. Not needed for sending.
- macOS or Linux.

```bash
make build
```

The binary is `target/release/qrx`.

## Use

On the sending machine:

```bash
qrx send report.pdf
```

```bash
qrx send src/ Cargo.toml .claude
```

```bash
tar c notes | qrx send - --name notes.tar
```

On the receiving machine, point the camera at the sender's terminal:

```bash
qrx recv -o received/
```

The receiver can start at any time and in any order of frames. It stops by itself once the data is complete, checks the SHA-256, and unpacks. The sender has no way to know, so stop it with `q`.

Each path given to `send` arrives under its own base name: `send samples/project a/b.png` gives `received/project/…` and `received/b.png`. Dot files, dot folders, empty folders, permissions (read, write and execute bits) and non-ASCII names are kept. A link inside a folder is sent as a link; a link given on the command line is followed. Owner and timestamps are not sent. Names with control characters are refused.

### send

| Option | Default | Meaning |
|---|---|---|
| `--fps <n>` | 10 | Frames per second. |
| `--qr-version <auto\|3..40>` | auto | Code density. `auto` picks the largest that fits the terminal. |
| `--ec <L\|M\|Q\|H>` | L | QR error correction. L holds the most data; lost frames are already covered by the fountain code. |
| `--no-compress` | off | Skip zstd. |
| `--name <file>` | stdin.bin | Name given to stdin data on arrival. |
| `--frames-out <dir>` | – | Write frames as PNG files and exit, instead of drawing. The folder must hold no images yet. |
| `--overhead <x>` | 1.3 | With `--frames-out`: frames written, as a multiple of the minimum. |
| `--px <n>` | 4 | With `--frames-out`: pixels per QR module. |

### recv

| Option | Default | Meaning |
|---|---|---|
| `-o, --out <dir>` | qrx-out | Folder to unpack into. |
| `--source <src>` | camera | `camera`, `camera:N`, `images:<dir>` or `video:<file>`. |
| `--list-cameras` | – | List capture devices and exit. |
| `--timeout <sec>` | none | Give up after this long, even when the source never opens or has gone silent. |
| `--max-size <size>` | 256M | Largest transfer to accept, unpacked: bytes, or a number with K, M or G, up to 4G. |
| `--force` | off | Replace files and folders of the same name in the output folder. |
| `--json` | off | Print the result as JSON, errors included. |

Exit codes: `0` received and verified, `1` error (a wrong option included), `2` source ended before the transfer was complete, `3` timeout, `130` interrupted with Ctrl-C. Nothing is written unless the transfer is complete and its hash matches.

The receiver does not trust the sender:

- It unpacks into a hidden staging folder inside the output folder and moves the entries into place only when every one was written. A refused, failed or interrupted bundle leaves nothing behind.
- It refuses to replace a file or folder that already exists, unless `--force` is given. With `--force`, the earlier copy is deleted only after the new one is in place.
- It checks that the output folder is writable before it starts. It learns the size and names within the first frames, so a transfer it would refuse, or that does not fit on the disk, stops in seconds, not at the end.
- It drops setuid, setgid and sticky bits and applies your umask, so nothing arrives wider than files you create yourself.
- It refuses a transfer larger than `--max-size`, or of more than 1,048,576 packets, before allocating memory for it. The status line and the result say why.
- It refuses entries outside the output folder, entries behind a link, hard links, device files, repeated names, paths over 4096 bytes, names with control characters, and bundles that need more than 10,000 folders they do not list. Names that differ only by case or accent form are refused on a disk that treats them as one.

### selftest

`qrx selftest <paths…>` sends in this terminal, reads the frames back in the same process, and compares what it read with the files on disk. One machine, one terminal.

| Option | Default | Meaning |
|---|---|---|
| `--source <src>` | the main screen | What reads the frames: `camera:N`, `images:<dir>` or `video:<file>`. |
| `--fps`, `--qr-version`, `--ec`, `--no-compress` | as for `send` | Sender settings. |
| `--timeout <sec>` | four passes plus 30 | Give up after this long, opening the source included. |
| `--keep <dir>` | – | Keep the files read back. Refuses names that already exist there. |
| `--json` | off | Print the result as JSON. |

Exit codes: `0` pass, `1` differences or an error, `2` stopped or incomplete, `3` timeout. Reading the screen is set up for macOS only.

## Checking results without a camera

These work the same for a person and for a script: no terminal UI, non-zero exit on failure, JSON on request.

| Command | What it does |
|---|---|
| `qrx send … --frames-out <dir>` | Dumps the frames as PNG files. Same code as the live sender, minus the terminal. |
| `qrx sim <in> <out> --profile <p>` | Damages frames the way a real channel would. Seeded, so runs repeat. |
| `qrx recv --source images:<dir>` | Feeds frame images through the real receiver. |
| `qrx recv --source video:<file>` | Same for a video, for example a phone recording of the sender's screen. |
| `qrx verify <expected> <actual>` | Compares two files or trees: paths (dot files included), sizes, SHA-256, executable bit, permissions wider than expected, empty folders. A link given as an argument is followed. Sockets and pipes, which `send` skips, are ignored. |
| `qrx selftest <paths> --source images:<dir>` | The self-test with stored frames in place of the screen. Needs a terminal. |

`sim` profiles, each adjustable with `--drop`, `--dup`, `--shuffle`, `--blur`, `--noise`, `--scale`, `--rotate`, `--seed`:

| Profile | Effect |
|---|---|
| `clean` | Nothing. |
| `lossy` | 30% of frames dropped, 10% repeated, order shuffled. |
| `camera` | Picture at 0.6x on a dark surround, rotated 2°, blurred, noisy, 15% of frames dropped. |

One command runs the whole round trip for a sample and verifies it:

```bash
make demo S=project PROFILE=camera
```

## Tests

```bash
make test
```

Unit tests: frame format, bundle packing and unsafe-path rejection, fountain coding under loss, terminal rendering, QR decoding, the simulator, `verify`.

```bash
make synthetic
```

Synthetic end-to-end tests, all in memory: pack data, produce the frame sequence, pass it through a faulty channel, read it back, unpack, compare. They cover every sample file on its own, every QR version with every error-correction level through real QR images, payloads from empty to 8 MB, 40 random folder trees with awkward names, and channels that lose up to 80% of frames, repeat, reorder and damage them. About 4 seconds.

```bash
make e2e
```

End-to-end tests drive the real binary: `send --frames-out` → `sim` → `recv` → `verify`. Every sample scenario runs under the `clean`, `lossy` and `camera` profiles: single image, PDF, archive and document; several files at once; folders; a project with dot folders and dot files; a dot folder on its own; edge files (empty, one byte, incompressible, all zeros); and the whole `samples/` tree. Further tests cover stdin, a lossy H.264 video round trip, failure cases, interrupts, and the live sender: it is run in a pseudo-terminal and its escape-sequence output is rebuilt into frames and decoded.

```bash
make check
```

Runs all three.

## Samples

`samples/` holds small files a developer typically moves around: images, PDFs, archives, documents, a small project with `.claude`, `.github`, `.vscode`, `.env`, `.gitignore`, and edge cases. [samples/README.md](samples/README.md) lists each one. Regenerate with `make samples`; the output is identical every time. The `.env` and `.claude` contents are inert fixtures.

## Live test

[docs/live-test.md](docs/live-test.md) is the step-by-step guide. It covers five setups: a one-command self-test, screen capture on one machine, a screen recording file, an iPhone as the Mac's camera, and two machines. It also explains the output, how to measure speed, and what to do when something does not decode.

The quickest check needs one Mac and one terminal. It draws the code, reads it back from the screen, and compares:

```bash
make selftest S=docs FPS=8
```

With two machines, both holding this repository. On the sender, in a window of at least 81 x 42 characters (leave `V=15` out to fit a smaller one):

```bash
make live-send S=docs V=15 FPS=8
```

On the receiver, camera pointed at the sender's screen:

```bash
make live-recv S=docs
```

It prints the transfer rate and `PASS` or `FAIL`.

## Tuning

- **Terminal**: line spacing must be 1.0, or gaps cut through the code. A smaller font fits a larger QR version.
- **Start low**: `--qr-version 15 --fps 8`. Raise one at a time while the receiver's "decoded" count keeps up with "frames".
- **Frame rate**: a 30 fps camera reads up to about 15 fps reliably. Above that some frames are missed, which costs time but never correctness.
- **Camera**: fill the picture with the code, keep it in focus, avoid glare. Raise screen brightness.
- **Density vs. rate**: if dense codes fail to decode, a lower version at a higher fps often moves more data.

## How it works

**Bundle.** Inputs are packed into a tar stream with fixed owner and time fields, then compressed with zstd unless that would make it larger. The payload is `"QRX1" | u16 length | JSON metadata (entries, size, SHA-256, and the top-level names if they fit in 512 bytes) | body`. Named pipes and sockets are skipped, and inputs over 4 GB are refused before they are read.

**Fountain code.** The payload is cut into symbols and encoded with RaptorQ (RFC 6330). The sender shows the source symbols, then repair symbols without end. Any set of slightly more packets than the source count recovers the payload, so missed, repeated and reordered frames do not matter and no back-channel is needed. Payloads over about 6.5 MB at v20 are split into blocks; each round shows one packet of every block in a fresh random order, so a camera that misses frames at a regular beat cannot starve one block. Every 64th frame repeats the start of the payload, so a receiver that joins late soon knows the size and names.

**Frame.** The bytes inside one QR code:

| Bytes | Field |
|---|---|
| 0 | magic (high nibble `0xD`) and protocol version (low nibble) |
| 1–4 | transfer id |
| 5–16 | RaptorQ transmission info, so a receiver can join mid-stream |
| 17–20 | RaptorQ block number and symbol id |
| 21… | symbol |
| last 4 | CRC-32 of the rest |

RaptorQ repairs missing packets but not wrong ones, so the CRC drops any damaged frame before it reaches the decoder.

**Display.** Each character cell shows two modules using ` `, `▀`, `▄`, `█` in fixed black on white, so the terminal theme has no effect. Each frame is one write inside a synchronized update to avoid tearing.

**Receive.** zxing-cpp finds and decodes the codes. Up to four transfers are collected side by side, and the receiver follows one of them. It switches to another after 15 different frames of that one with nothing new from the current one, which means the sender was restarted. A still picture of an old code therefore changes nothing. If the source ends or time runs out first, a transfer that is already complete still counts, provided more of it was read than of the one followed. On completion the payload hash is checked and the bundle is unpacked; entries with absolute paths or `..` are refused before anything is written.

## Layout

| Path | Role |
|---|---|
| `src/protocol.rs` | frame format, payload envelope |
| `src/bundle.rs` | pack paths to tar, safe unpack |
| `src/fountain.rs` | RaptorQ packet stream and assembler |
| `src/render.rs` | QR matrix to terminal half-blocks or image |
| `src/send.rs` | live sender and frame dump |
| `src/source.rs` | frame sources: camera, image folder, video |
| `src/decode.rs` | QR decoding |
| `src/recv.rs` | receive state machine and loop |
| `src/selftest.rs` | one-terminal self-test: send, read back, compare |
| `src/sim.rs` | channel simulator |
| `src/verify.rs` | tree comparison |
| `examples/gen-samples.rs` | builds `samples/` |
| `tests/synthetic.rs` | in-memory frame-sequence tests |
| `tests/e2e.rs` | end-to-end tests through the binary |
| `docs/live-test.md` | live test guide |
| `HANDOVER.md` | project state, first steps on a new machine, open questions |
| `CLAUDE.md` | instructions Claude Code loads by itself |
| `.claude/commands/` | `/check` runs the linter and all tests; `/transfer <path>` sends a path through a simulated camera |

## Limits

- One transfer at a time, up to 4 GB and 1,048,576 packets; the receiver accepts 256 MB unless `--max-size` raises it. In practice the channel speed sets the limit.
- Camera input is a single stream; the receiver looks at every frame it is given.
- Not tested on Windows.
