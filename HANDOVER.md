# qrx handover

State of the qrx project on 2026-12-28, and what to do first on the next machine.
For: the developer continuing on another machine, and any coding agent working with them

## Status at handover

| Area                     | State                                                                                        |
| ------------------------ | -------------------------------------------------------------------------------------------- |
| Build                    | Release and debug builds pass; `cargo clippy --all-targets` reports nothing                  |
| Tests                    | 314 pass: 198 unit, 12 synthetic, 104 end-to-end                                             |
| Checked without hardware | Whole pipeline through stored frames, a simulated camera, a video file and a pseudo-terminal |
| Not checked              | Reading a real screen, reading a real camera, real transfer speed                            |
| Version control          | Git, branch `main`, public on GitHub; each commit builds and passes its own tests |
| Code review              | Done twice, on 2026-12-22 and 2026-12-23; every reported finding is fixed                    |
| Built on                 | macOS 27.2.1 arm64, rustc 1.92.0, CMake 4.2.1, ffmpeg 9.1                                    |

> [!important]
> No transfer has yet passed through a real screen capture or camera; every live step below is still a first attempt.

## What qrx is

One binary, `qrx`, that moves files between two screens with no network.
The sender packs files into tar, compresses with zstd, splits the result with a RaptorQ fountain code, and shows each packet as a QR code in the terminal.
The receiver reads frames from a camera, a screen, images or a video, and writes the files only when the whole payload has arrived and its SHA-256 matches.
[README.md](README.md) has the commands, options, frame layout and file map.

## Move the project

Copy the folder without `target/` (4.4 GB of build output) and `out/`.
The archive is about 1.1 MB, git history included.
Run this from the folder that contains `qr-reader`:

```bash
tar --exclude 'qr-reader/target' --exclude 'qr-reader/out' -czf qr-reader.tgz qr-reader
```

Unpack it on the new machine:

```bash
tar -xzf qr-reader.tgz
```

Then rebuild the samples there, once Rust and CMake are installed:

```bash
make samples
```

macOS `tar` changes the spelling of the umlaut in `überblick.md`; without this step `verify` reports a false `FAIL` for `S=project` and `S=all` between two machines.

Install these before building:

| Tool               | Needed for                     | Version used so far | macOS install            |
| ------------------ | ------------------------------ | ------------------- | ------------------------ |
| Rust 1.88 or newer | everything                     | 1.92.0              | `brew install rust`      |
| C++ compiler       | building the QR decoder        | Apple clang         | `xcode-select --install` |
| CMake              | building the QR decoder        | 4.2.1               | `brew install cmake`     |
| ffmpeg             | camera, screen and video input | 9.1                 | `brew install ffmpeg`    |

The first build compiles the zxing-cpp decoder from C++ source, so it takes much longer than later builds.

## First steps on the new machine

Run these in order, in Terminal or iTerm, and stop at the first one that fails.

1. Build and run every test.
   Expect four `test result: ok` lines and no `FAILED`.

   ```bash
   make check
   ```

1. Run a full round trip through the simulated camera.
   Expect `PASS  6 entries identical`.

   ```bash
   make demo S=docs PROFILE=camera
   ```

1. List the capture devices and note the number in front of `Capture screen 0`.

   ```bash
   make cameras
   ```

1. Run the one-terminal self-test.
   Keep the terminal fully visible on the main display until it ends.
   Expect `self-test PASS`.

   ```bash
   make selftest S=docs FPS=8
   ```

1. With a second machine and a camera, run the sender on one and the receiver on the other.
   [docs/live-test.md](docs/live-test.md) describes the setup, the output and a speed grid to fill in.

   ```bash
   make live-send S=docs FPS=8
   ```

   ```bash
   make live-recv S=docs
   ```

> [!important]
> Run live steps from a regular terminal app; macOS then ties the Screen Recording or Camera permission to that app.

## Live attempts on the first machine

All four ran inside the Claude desktop app's terminal pane, 80 columns by 24 rows.

| Attempt                                               | Result                                                                   | What changed afterwards                                                                        |
| ----------------------------------------------------- | ------------------------------------------------------------------------ | ---------------------------------------------------------------------------------------------- |
| `make live-send S=docs V=15 FPS=8`                    | Refused: version 15 needs 81x42                                          | The error now names the largest version that fits (6 in 80x24)                                 |
| `make live-recv S=docs SRC=camera:6`                  | No output; Ctrl-C left `ffmpeg` running                                  | 15 s first-frame limit, an `opening camera` line, and an interrupt handler that stops `ffmpeg` |
| `make selftest S=docs FPS=8`                          | `camera 6 gave no picture within 15 s`, clean exit                       | The capture command now passes each picture on once; see below                                 |
| `make selftest S=docs FPS=8`, after the second review | Stopped with Ctrl-C while opening the screen; exit 130, no `ffmpeg` left | Nothing; the capture fix is still unproven                                                     |

Findings from the third attempt:

- ffmpeg opens the screen device, configures it, picks the `uyvy422` pixel format, then waits for a first frame that never arrives.
- That is what a missing Screen Recording permission looks like.
- On 2026-12-23 macOS reported that Screen Recording is not allowed for commands started from this app; that was asked from the coding agent's shell, not from the terminal pane.
- Whether macOS ever showed a permission prompt is not known.
- The app starts child processes through a helper named `disclaimer`, so the permission may not attach to the app itself.
- While it waits, ffmpeg ignores both interrupt and terminate signals; only a kill signal stops it.

The second review found another reason for live capture to fail, separate from the permission.
ffmpeg was started without a frame-rate mode, so it would fill the time between two macOS pictures with about 33,000 copies of the first one, and the receiver would never reach the second.
This comes from reading ffmpeg's code path, not from a live run.
The receiver now passes `-fps_mode passthrough` (`-vsync passthrough` before ffmpeg 5.1), so every picture arrives once.

## Live attempts on the second machine

On 2026-12-28 the user ran `target/release/qrx recv -o ~/qrx-received --source camera:0` three times.

- The camera gave about 29 pictures each second at 1920x1080.
- `decoded` stayed at 0 in each run, and the cause is not known.
- The first run was only a test. The sender was active in the later runs.
- That build did not say what the camera saw. The current build does, so repeat the run and record that line.

## Features added on 2026-12-28

| Feature | How it works |
| --- | --- |
| Progress | `src/progress.rs` draws a bar, the speed, the time left and the file list. A second thread redraws it when the camera gives no picture |
| What the camera sees | zxing-cpp returns codes that it finds but cannot read. A code that it does not find at all counts as no code |
| `--source iphone` | The camera list gives the names. The receiver opens the matches in order until one gives a picture |
| File status | The metadata has a file list with end offsets. The frame layout and the protocol version did not change |
| Resume, on by default | `src/resume.rs` stores the raw frames. The next run sends them through the normal frame parser |
| Second try | A camera transfer that fails its hash check is collected again, up to 3 times in total |
| Sender progress | The sender counts the packets that it showed for each file. It cannot know what the receiver read |
| Damaged frames | A frame that fails its CRC-32 is dropped and counted in `codes_damaged` |
| Resend code | `src/resend.rs`. The receiver says how many packets are missing. `send --resend` shows only new repair packets. The frame layout did not change |
| Guided mode | `src/guide.rs`. `qrx` with no command asks what to do and for the paths, runs the same code as `send` and `recv`, then offers the next step |
| Pause, stop and states | `src/control.rs`. The receiver turns off line input but keeps Ctrl-C as a signal. It gives the terminal back in every case |
| Camera menu | `src/picker.rs`. `recv` without `--source` shows it if the Mac has several cameras |
| `auto` stops at version 15 | A large window gave version 40, which no camera test supports. A small window shows a tip |
| `make install` | Copies the binary to `~/.local/bin` |

Tests with stored pictures and a stand-in for `ffmpeg` cover these features. No real camera has tested them.

The build of 2026-12-23 and the current build read each other's frames; this was checked by hand with the `lossy` profile. An older receiver learns the size and names of a transfer only at the end if the metadata is larger than 512 bytes.

Payload size in bytes, before and after the file list:

| Sample | Before | After | Change |
| --- | ---: | ---: | ---: |
| `project` | 1,863 | 2,559 | +37.4% |
| `pdfs` | 4,985 | 5,054 | +1.4% |
| `docs` | 9,904 | 9,580 | -3.3% |
| `archives` | 47,323 | 47,409 | +0.2% |
| `images` | 89,624 | 89,674 | +0.1% |
| `edge/random-256k.bin` | 262,839 | 262,877 | +0.0% |
| all | 416,066 | 417,383 | +0.3% |

The increase for `project` is one more frame at version 20. Its list names 16 small files.

## Two-way link, started on 2026-12-28

Each terminal will show two codes at once: data and system messages. No command uses this yet.

| Part | State |
|---|---|
| Frames of version 2 and `protocol::classify`, which sorts codes by content | Built and tested |
| File lists with SHA-256, choice, batches (`src/offer.rs`) | Built and tested |
| Safe saving, file by file (`src/inbox.rs`) | Built and tested |
| Engine for both directions (`src/link.rs`) | Built and tested in memory, `tests/link.rs` |
| Terminal app with both codes, checklist and panes | Not started. It waits for one real camera transfer in each direction |
| Removal of `send`, `recv`, `selftest` and the iPhone camera | Not started |

- The sender waits for `saved` before it shows the next batch. One system message can then describe one object only.
- The engine keeps the packets of an open batch in memory. It does not write them to the disk yet, so they are lost if the receiver closes.
- An existing file has the same status only if its content and its executable bit are equal and its permissions are not wider.

## Open questions

| Question                                                                      | How to answer it                                           |
| ----------------------------------------------------------------------------- | ---------------------------------------------------------- |
| Why did the camera of the second machine decode nothing?                      | Repeat the run and read what the camera sees               |
| Does `--source iphone` get a sharp picture of a screen?                       | Option C or D in [docs/live-test.md](docs/live-test.md)    |
| Does the screen device deliver frames on macOS 27 once permission is granted? | Step 4 above, from a regular terminal app                  |
| At which QR version and frame rate does a real camera stop reading?           | Speed grid in [docs/live-test.md](docs/live-test.md)       |
| What is the real transfer speed?                                              | `speed` line of the self-test, `KB/s` line of the receiver |
| Does the camera route work on Linux?                                          | `make live-recv` on Linux; the `v4l2` path has never run   |

What each self-test outcome means:

| Outcome                                                                          | Meaning                                                  | Next step                                                                                             |
| -------------------------------------------------------------------------------- | -------------------------------------------------------- | ----------------------------------------------------------------------------------------------------- |
| `self-test PASS`                                                                 | Screen reading works                                     | Measure speed at higher `V=` and `FPS=`                                                               |
| `gave no picture within 15 s`, permission already granted and terminal restarted | The screen device does not deliver frames on this system | Prove the chain with a screen recording file (option B in the guide), then replace the capture method |
| `no code yet in N pictures`, N rising                                            | Frames arrive but hold no readable code                  | Move the terminal to the captured display, uncover it, enlarge the font, or pass `SCREEN=camera:N`    |
| `timeout` with some packets                                                      | Codes are read too slowly                                | Lower `FPS=` or `V=`                                                                                  |

## What to report back

Collect this when a live step fails or passes, so the next session can act on it:

- The complete output of the failing command, or the JSON from `target/release/qrx selftest samples/docs --fps 8 --json`.
- The terminal app used, and whether macOS showed a permission prompt.
- The output of this block:

```bash
sw_vers
ffmpeg -hide_banner -version | head -1
stty size
target/release/qrx recv --list-cameras
```

## Review findings and fixes

Two reviews were done: a broad one on 2026-12-22 and a bug hunt over the whole code on 2026-12-23.

### First review, 2026-12-22

It covered performance, security, practices, patterns, testability, maintainability and documentation.
All ten findings are fixed, and each fix has a test.
The receiver now treats the sender as untrusted; the README lists what it refuses.

| Area        | Finding                                                              | Fix                                                                                                      |
| ----------- | -------------------------------------------------------------------- | -------------------------------------------------------------------------------------------------------- |
| Security    | A bundle the receiver rejected still left earlier entries on disk    | Unpack into a staging folder inside the output folder; move into place only when every entry was written |
| Security    | Receiving overwrote files of the same name without asking            | Refuse unless `recv --force` is given                                                                    |
| Security    | Setuid, setgid and world-writable modes from the bundle were applied | Special bits are dropped and the receiver's umask applies                                                |
| Security    | A 33 KB payload inflated to 1 GiB in memory                          | `recv --max-size`, default 256M, checked before inflating                                                |
| Security    | One crafted frame made the receiver allocate 334 MB                  | The claimed size obeys the same limit, and a transfer may have at most 1,048,576 packets                 |
| Security    | Private files (0600) arrived as 0644, and `verify` printed PASS      | Permission bits are carried; `verify` reports anything wider than expected                               |
| Security    | File names from the bundle were printed unescaped                    | Names with control characters are refused, and printed names are escaped                                 |
| Correctness | `recv --timeout` did not fire while a frame read blocked             | A watchdog stops the source at the deadline; the result is a timeout, exit code 3                        |
| Correctness | A symbolic link given as an argument was sent as a bare link         | `send` and `verify` follow a link named on the command line; links inside folders stay links             |
| Build       | `rust-version` said 1.87; the code needs 1.88                        | Set to 1.88 in `Cargo.toml` and the README                                                               |

The old attack frame is now refused with no allocation.
The largest claim still accepted costs 33 to 37 MB of memory, measured, against 334 MB before.
Since the second review the receiver holds up to four transfers side by side, so four such claims would cost about 150 MB; that sum is calculated, not measured.

Measured during the first review, on the first machine:

| Step                                                   | Cost    |
| ------------------------------------------------------ | ------- |
| Decode one 1920x1080 picture holding a version 20 code | 1.8 ms  |
| Decode one 3456x2234 picture                           | 6.3 ms  |
| Encode and render one version 20 frame                 | 3.6 ms  |
| Encode and render one version 40 frame                 | 11.5 ms |

Processing is far faster than any camera frame rate, so the optical channel sets the speed, not the code.

### Second review, 2026-12-23

| Area        | Finding                                                                                    | Fix                                                                                                      |
| ----------- | ------------------------------------------------------------------------------------------ | -------------------------------------------------------------------------------------------------------- |
| Capture     | ffmpeg repeated every macOS capture picture thousands of times                             | Frame-rate mode `passthrough`; not yet checked on a real capture                                         |
| Security    | A link spelled in another case or accent form let a bundle write outside the output folder | Folders are created one by one and links are never followed                                              |
| Security    | Very long paths in a bundle kept the receiver busy for over a minute                       | Paths over 4096 bytes and more than 10,000 unlisted folders are refused; link checks use a sorted lookup |
| Data loss   | `selftest --keep` replaced files of the same name                                          | Existing names are refused before anything is shown                                                      |
| Data loss   | `recv --force` could delete the earlier copy when putting the new one in place failed      | The earlier copy is moved back, or kept and named in the error                                           |
| Correctness | `tar ... \| qrx send -` failed on macOS                                                    | Keys are read from the terminal behind stdout                                                            |
| Correctness | 10-bit video could not be read                                                             | ffmpeg converts every picture to 8-bit grey                                                              |
| Correctness | A stray code could wipe or block a transfer                                                | Up to four transfers are collected side by side                                                          |
| Correctness | A transfer that would be refused was refused only at the end                               | Size and names are checked within the first frames; the sender repeats them every 64th frame             |
| Correctness | `--timeout` and `--json` were ignored while the source opened                              | Both cover opening the source                                                                            |
| Correctness | `--force` could not replace a read-only folder                                             | Permissions are widened for the move and set again afterwards                                            |
| Correctness | `send` hashed and packed inputs over 4 GiB, and sent pipes and sockets as nothing          | Sizes are added up first; inputs with nothing to send are refused                                        |
| Correctness | `verify` hung on named pipes                                                               | Pipes and sockets are not opened                                                                         |
| Correctness | `sim` and `send --frames-out` mixed new frames with old ones                               | A folder that already holds images is refused                                                            |
| Correctness | A complete transfer was reported as incomplete when another code had been seen first       | It counts when the source ends, if more of it was read than of the one followed                          |
| Correctness | A full disk was noticed only after the whole transfer                                      | Free space is compared with the announced size within the first frames                                   |
| Correctness | Ctrl-C while the self-test compared files left its temporary copy behind                   | The copy is removed before the program exits                                                             |
| Correctness | Very deep folders ran out of open files, and a failed cleanup said nothing                 | One folder is open at a time; anything that cannot be removed is named                                   |
| Correctness | Output into a closed pipe crashed                                                          | Results are written without panicking                                                                    |
| Terminal    | A closed window or a stop signal left the terminal hidden or a process running             | One interrupt handler stops ffmpeg, restores the terminal and exits with 130                             |

Known and left as they are:

- One crafted frame that copies the visible transfer id can spoil a transfer; the hash check then refuses it. The channel has no authentication.
- Links that point outside the output folder are created as links, and never written through.

## Design decisions

| Decision                                                                | Reason                                                                                                                                                  |
| ----------------------------------------------------------------------- | ------------------------------------------------------------------------------------------------------------------------------------------------------- |
| zxing-cpp for decoding, built from source                               | The pure-Rust `rqrr` read 0 of 10 version-20 codes after a 2-degree rotation or a 0.6x resize; zxing-cpp read all of them and ran 10 to 30 times faster |
| ffmpeg child process for camera, screen and video                       | One input path for all three, and no native camera binding to build                                                                                     |
| RaptorQ fountain code                                                   | The channel is one-way and lossy; any set of slightly more packets than the source count rebuilds the payload                                           |
| Random block order in every round                                       | A fixed order let a regular loss pattern starve one block; payloads above about 6.5 MB at version 20 have several blocks                                |
| Debug assertions off for dependencies                                   | `raptorq` re-checks its matrix at every step when they are on: 4 s for 1 MB, over 4 minutes for 4 MB                                                    |
| 15 s limit on the first frame, and an interrupt handler                 | A capture device waiting for permission blocks forever, and ffmpeg ignores Ctrl-C in that state                                                         |
| Fixed black on white, 2-module quiet zone                               | Independent of the terminal theme; the decoder reads it in tests                                                                                        |
| Validate every path before unpacking; write only after the hash matches | A damaged or hostile payload never reaches the disk                                                                                                     |
| The receiver stores raw packets before the hash check, unless `--no-resume` is given | A stopped transfer can continue without an option that people forget. The owner chose this on 2026-12-28. The packets stay in one private file, and received files still wait for the hash |
| A person carries the resend code from the receiver to the sender | The channel is one-way. A return channel needs a camera on the sending machine |
| A resend shows new repair packets, not the lost packets | Any new packet replaces any lost one, so the code stays short and needs no list of packets |
| Transfer id from the payload hash | A restarted sender continues the same transfer |

## Test harness

| Command                                                 | Covers                                                                                                                                      | Size                 |
| ------------------------------------------------------- | ------------------------------------------------------------------------------------------------------------------------------------------- | -------------------- |
| `make test`                                             | Unit tests in every module                                                                                                                  | 198 tests, about 2 s |
| `make synthetic`                                        | In memory: pack, frame sequence, faulty channel, read back, compare                                                                         | 12 tests, 6 to 20 s  |
| `make e2e`                                              | The real binary: 17 scenarios through clean, lossy and camera channels, plus video, pseudo-terminal, interrupt, refusal and self-test cases | 104 tests, 20 to 60 s |
| `make check`                                            | All three                                                                                                                                   | About 1 minute       |
| `make demo S=<sample> PROFILE=<clean, lossy or camera>` | One sample through send, simulated channel, receive, verify                                                                                 | Seconds              |

A few end-to-end tests need `ffmpeg` and several need the `script` command.
A test that lacks its tool prints `SKIPPED` and passes; no test skipped on the first machine.

## Known limits

- Expected speed is 5 to 40 KB/s, far below WiFi; nothing has been measured on real hardware.
- An 80x24 terminal fits only version 6, which carries 104 bytes per frame; version 20 needs 101x52 and carries 832.
- The self-test reads the screen on macOS only.
- A full-resolution screen is a large picture to decode 30 times a second; the cost has not been measured.
- Camera listing is written for macOS and Linux only.
- Inputs and payloads are capped at 4 GiB, and a payload at 1,048,576 packets; `recv` accepts 256 MB unless `--max-size` raises it.

## Rules for continuing

- Run `make check` and `cargo clippy --all-targets` before calling a change done; both are clean at handover.
- Change `examples/gen-samples.rs` and run `make samples` to alter samples; do not edit files under `samples/` by hand.
- The `.env` and `.claude` files under `samples/project` are inert test fixtures with fake values.
- Bump the protocol version in byte 0 of the frame when the frame layout changes.
- Write no comments in the code; the owner asked for this, and all 370 were removed on 2026-12-22. Help text for the CLI lives in `#[arg(help = ...)]` attributes in `src/main.rs`.
- A person must answer macOS permission prompts; a coding agent must not approve them.
- Session history stays on the first machine; this file and the two documents it links are the record.

## Next work

1. Run the first steps above and record the results.
1. Fill the speed grid in [docs/live-test.md](docs/live-test.md).
1. If the screen device never delivers frames, replace it; a small ScreenCaptureKit helper or repeated `screencapture` calls are the two candidates.
1. Speed ideas not started: several codes per frame, and tuning version against frame rate per camera.
