# qrx

Screen-to-screen file transfer over animated QR codes. Two laptops face each other, and each camera reads the codes on the other screen. No network, no cable.

```
sender:    files, folders -> tar -> zstd -> RaptorQ packets -> QR frames in the terminal
receiver:  camera / images / video -> QR decode -> RaptorQ -> SHA-256 check -> unpack
```

> [!note]
> The tests use stored frames and a simulated camera. On 2026-12-29, one file of 27.25 MB moved between two laptops through their cameras at 32 KB/s on average. No transfer is compared with `verify` yet, and colour codes are not confirmed with a real camera. [docs/live-test.md](docs/live-test.md#two-laptops-linked) has the first check.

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

On macOS, install them with:

```bash
xcode-select --install
```

```bash
brew install rust cmake ffmpeg
```

Then get the project and build it. The first build compiles the QR decoder from C++ source, so it takes longer than later builds.

```bash
git clone https://github.com/odere-pro/qrx.git
```

```bash
cd qrx && make build
```

The binary is `target/release/qrx`. To run it as `qrx` from any folder, install it:

```bash
make install
```

This copies the binary to `~/.local/bin`. Use `make install PREFIX=<dir>` for another place. The command says if that folder is not on your `PATH`.

## Use

### Link two laptops

Put the laptops face to face, so that each camera sees the other screen. Run the same command on both:

```bash
qrx
```

Each screen shows a small code on the left and a large code beside it. A side that has files to send fills its window with more large codes. Before the link, each place shows the same waiting code. During the transfer, each place holds three codes in red, green and blue. A large **data code** carries the file list, the choice and the files. The small **system code** carries the state, the progress, the missing packets, a pause and a stop. No file is sent before both sides read each other.

1. Wait for `● connected` in the bar at the bottom.
2. Press `s` on one side. Type the paths, or drag the files into the window. Tab completes a name.
3. Watch the log and the status of each file on both screens. All files that are missing on the other side are sent, without a question.
4. Send more, in one or in both directions, or press `q`.

The bar at the bottom is one line. It starts with the state:

| State | Colour | Meaning |
|---|---|---|
| `○ not connected` | yellow | The two sides do not read each other yet. Nothing is sent |
| `● connected` | green | The two sides read each other. No transfer runs |
| `● sending list`, `● reading list` | green | The list of the files moves. The files come after it |
| `● choose files` | yellow | With `--ask`: accept the list, or change it |
| `● other side chooses` | green | The other side runs with `--ask`. Press Enter there |
| `● in progress` | green | Files move |
| `‖ paused` | yellow | The transfer waits on both sides |
| `✓ finished` | green | All files of the transfer have their last status |
| `✗ connection lost` | red | No code was read for 3 seconds. The transfer continues when the camera reads again |
| `■ stopped`, `✗ error` | red | The transfer ended before all files arrived |

Before the two sides are connected, three checks follow: the camera with its number, `this side reads` and `other side reads`. A check that is good has a green tick.

| Icon | Meaning |
|---|---|
| `↑ ━━━─────── 37% 1/4 150 KB/400 KB` | Sent: the progress, the files and the size |
| `↓` | Received, with the same parts |
| `↑ list ━━━━────── 40%` | The progress of the file list |
| `active 1:15` | The time since the start of the app |
| `1.1 KB/s`, `6:10 left` | The speed and the time left, if the window has room |
| `✗ 2 not finished` | The count of files that did not arrive |

The space under the small code says what to do now and which keys work. The space below the codes shows the files and, below them, the log.

The log scrolls by itself. It has a line for each step, and a line with the progress every 5 seconds:

```
Log
   0:03  camera:0 (1920x1080) works
   0:09  connected
   0:09  ↑ sending the file list, 19.4 KB
   0:28  ↑ sending 540 entries, 1.03 MB
   0:33  ↑ 0%  5.2 KB/1.03 MB  0/540 entries  1.0 KB/s  17:06 left
```

If nothing new arrives for 10 seconds, the log says it. Press `h` to hide the files. The log then gets their space.

An existing file with other content is never replaced. To choose the files, or to replace such a file, start the receiving side with `qrx --ask`. New files are then ticked, and a file with other content shows "replace?" and is not ticked.

To offer files at once, name them:

```bash
qrx report.pdf notes/
```

| Key | Effect |
|---|---|
| `s` | Send files |
| `o` | Change the folder for the files that arrive, when no transfer runs |
| Space or `p` | Pause or continue both sides |
| Up, Down, Page Up, Page Down, Home, End | Scroll through a file list that is longer than its place on the screen |
| `h` | Hide or show the files. The log gets the space |
| `f` | Follow the file that moves again, after you scrolled |
| Tab | Scroll the other list, when both sides send |
| `r` | Try the camera again after an error |
| `q`, Esc or Ctrl-C | Stop both sides during a transfer, or else quit. A second `q` quits without an answer from the other side |

| Status on the sending side | Status on the receiving side | Meaning |
|---|---|---|
| `ready` | | The two sides are not linked yet |
| `offered` | `offered` | The other side has not chosen yet |
| `waiting` | `waiting` | The file comes later |
| `sending` | `receiving` | The file is in the current batch |
| `sent` | `saved` | The SHA-256 matches and the file is on the disk |
| `already there` | `already here` | The same file exists, so it is not sent |
| `not wanted` | `not chosen` | The receiving person did not tick it |
| `changed` | `failed` | The file changed after the list was made. Send it again |
| `failed` | `failed` | The file was damaged or could not be saved, also after 3 more attempts |
| `unfinished` | `unfinished` | The transfer stopped first |

| Option | Default | Meaning |
|---|---|---|
| `-o`, `--out DIR` | `qrx-out` | Folder for the files that arrive. |
| `--camera N` | the only one, or a menu | Camera that looks at the other laptop. An iPhone is not offered. |
| `--ask` | off | Choose the files that arrive. Without it, all new files are saved, and an existing file is never replaced. |
| `--once` | off | Quit when both sides have nothing left to send. |
| `--json` | off | With `--once`: print the result as JSON. |
| `--idle SECONDS` | `600` | Close the app after this time with nothing to do after a transfer. A key starts the time again. `0` keeps the app open. |
| `--fps N` | `auto` | Pictures per second. `auto` starts at 15 and goes from 5 to 30, by what the other side reads. |
| `--codes N` | `16` | Most data codes on the screen at once while this side sends. |
| `--no-colour` | off | Show black and white codes only. |
| `--log-dir DIR` | `~/.qrx/logs` | Folder for the log file of this session. The variable `QRX_LOG_DIR` sets it too. |
| `--no-log` | off | Keep no log file. |
| `--qr-version V` | `auto` | Version of the data code. `auto` takes what gives the most data in this window, up to 20. |
| `--max-size SIZE` | no limit | Largest set of files to send or accept, such as `500M` or `8G`. |
| `--save-picture FILE` | off | Keep one camera picture, to see why no code is read. |

Exit codes: `0` finished, `1` an error or a file that failed, `2` the other side stopped first or was not seen for the idle time, `130` you stopped a transfer.

A stop signal (interrupt, terminate or a closed terminal window) closes the app as `q` does: the other side is told, the camera stops and the log is closed.

- **Window:** version 10 needs 104 x 32 characters, and version 15 needs 124 x 42. A smaller window shows the size that it needs. With version 10 and 37 rows or more, the file lists get the full width below the codes.
- **Brightness:** in a dark room, full brightness is too much for a camera. Lower both screens by 3 to 4 steps with the keys of the keyboard.
- **After a break:** run the same command again. Saved files are skipped, and the packets of an open batch are kept in the output folder until the transfer ends.
- **Speed:** the defaults are the fastest settings. A side that sends fills its window with colour codes and shows up to 30 pictures each second. The log says how many codes are on the screen. The text under the small code says how much the other side reads.

  | Window of the sender | Codes | Data in each picture, colour | At 15 pictures/s | At 30 pictures/s |
  |---|---|---|---|---|
  | 104 x 32 | 1 | 0.7 KB | 11 KB/s | 22 KB/s |
  | 240 x 52 | 2 | 4.5 KB | 68 KB/s | 135 KB/s |
  | 240 x 66, a full screen of 16 inches | 2 | 4.5 KB | 68 KB/s | 135 KB/s |
  | 300 x 80, a smaller font | 7 | 8.3 KB | 124 KB/s | 248 KB/s |

  These numbers are the most that the settings give. With `--no-colour`, each number is one third. Two linked apps without a camera sent 2.86 MB in 30 s. Real cameras did not confirm these numbers. On 2026-12-29, one file of 27.25 MB arrived at 32 KB/s on average. With 6 black and white data codes on the screen, that run gave 40 KB/s on average. The camera read no red and no blue code.
- **Colour codes:** one place holds three codes, in red, green and blue. Both laptops need this build. A camera that blurs colours reads only the green code. If the other side reads less than 36 % for 8 s, the sender changes to black and white and tries colour again later. It changes after 4 s if the other camera reports that it reads one colour only. The receiver learns the 8 colours from each picture, so True Tone, Night Shift and the colour profile of the screen need no change. No real camera has confirmed this. In two real runs before this reader, the camera read no red and no blue code.
- **Pictures per second:** a transfer starts at 15, and the app tries the next speed every 4 s, up to 30. It keeps a speed only if more codes arrive each second. It does not try a speed above the picture rate that the other camera reports, plus 10 %. Lost codes cost nothing, because each code repairs any other. A side that has no answer to follow shows 5 pictures each second. This is before the link, while the link is lost, while the side waits, and on a side that only receives. A fixed `--fps N` is not affected.
- **Small code:** it changes at most 4 times each second. A camera picture that mixes two screen pictures thus still reads it.
- **Picture clock:** every 1 s, the sender compares the codes that arrived with the codes that it showed. If less than 90 % arrived, its next picture comes a quarter of a picture period later. The clock does not move while the other camera reports that it reads each data code in 90 % of its pictures: the loss then has another cause. If the loss comes back within 20 s, the next move is three quarters, which is the other direction, and the sender keeps the direction that held longer. This moves the screen pictures away from the moment when the camera takes its picture. Only a model of a drifting camera has tested this, not a real camera.
- **Size of the squares:** one square of a code is as wide as one character. Make the font smaller to get smaller squares and more codes. Make it larger if the other side reads little at 10 pictures/s or less, or if the colour codes are not read. While it is linked and reads data codes, the side that receives says under the small code: `One square of the other screen is N camera pixels wide.` With N of 4.2 or more it adds `The font there can be smaller: more codes fit.` With N below 3.5 it adds `If codes are lost, make the font there larger.` The side that sends gets the same number from the other side and says after the speed: `One square of this screen is N camera pixels wide there.` It adds `The font here can be smaller: more codes fit.` or `If codes are lost, make the font here larger.` with the same limits. A real run read squares of 3.8 pixels without loss. The smallest width that a real camera reads is not known.
- **Size:** the app has no limit for a set of files. It sends them in batches of 256 KB, and a larger file is one batch. One file can hold at most 1,048,576 packets: about 250 MB with version 10 and 720 MB with version 18. The time is the real limit: 1 GB needs more than 2 hours at 130 KB/s.
- **Session log:** each run of the app writes one file, `~/.qrx/logs/qrx-<time>-<process>.jsonl`, and prints its path at the end. Each line is one JSON object: `start` with the settings, `log` with a line of the screen log, `sample` every 2 s and one more at the end, and `end` with the result. Both laptops write the same lines. A sample has the clock time `unix`, what this side shows (`show`), the progress in each direction (`sending`, `receiving`), the codes read by kind (`link`), and what the camera sees (`sight`, `camera`). A field that does not apply is `null`. The log of each laptop stays on that laptop: use `unix` to align the two. [src/terminal/AGENTS.md](src/terminal/AGENTS.md) names each field. The file holds file names and sizes, but no file content, and only you can read it. It grows by 1 to 2 MB for each hour. Delete old files when you do not need them.
- **Scripts:** the app needs a terminal. Without one, `qrx` prints the help text and gives exit code `1`.

### One-way commands

Use these if only one machine has a camera. The receiver cannot answer, so the sender does not know what arrived.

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

To use an iPhone as the camera of a Mac, name it as the source:

```bash
qrx recv -o received/ --source iphone
```

The receiver can start at any time and in any order of frames. It stops by itself once the data is complete, checks the SHA-256, and unpacks. The sender has no way to know, so stop it with `q`.

Each path given to `send` arrives under its own base name: `send samples/project a/b.png` gives `received/project/…` and `received/b.png`. Dot files, dot folders, empty folders, permissions (read, write and execute bits) and non-ASCII names are kept. A link inside a folder is sent as a link; a link given on the command line is followed. Owner and timestamps are not sent. Names with control characters are refused.

### States and keys

This section describes `send` and `recv`. The first line of the live view starts with the state of the transfer:

| State | Sender | Receiver |
|---|---|---|
| `not started` | It packs the files. | It opens the camera or waits for the first frame. |
| `in progress` | It shows frames. | It collects packets. |
| `paused` | The picture stands still. | It ignores the camera. With images or video, it waits. |
| `stopped` | You stopped it before every file was shown. | You stopped it before the end. |
| `finished` | Every file was shown in full. | The files are checked and saved. |
| `error` | The message says why. | The message says why. |

| Key | Effect |
|---|---|
| Space or `p` | Pause, and continue |
| `q` or Esc | Stop, and show a summary |
| Ctrl-C | Stop at once |

- The two sides do not know the state of each other. A pause on one side does not pause the other side.
- `--timeout` continues to count during a pause.
- The receiver reads keys only if its input is a terminal.

### send

| Option | Default | Meaning |
|---|---|---|
| `--fps <n>` | 10 | Frames per second. |
| `--qr-version <auto\|3..40>` | auto | Code density. `auto` picks the largest that fits the terminal, up to 15. A camera reads that density more easily. Use a number for a higher version. |
| `--ec <L\|M\|Q\|H>` | L | QR error correction. L holds the most data; lost frames are already covered by the fountain code. |
| `--no-compress` | off | Skip zstd. |
| `--name <file>` | stdin.bin | Name given to stdin data on arrival. |
| `--frames-out <dir>` | – | Write frames as PNG files and exit, instead of drawing. The folder must hold no images yet. |
| `--overhead <x>` | 1.3 | With `--frames-out`: frames written, as a multiple of the minimum. |
| `--px <n>` | 4 | With `--frames-out`: pixels per QR module. |
| `--resend <code>` | – | Send only the missing part of an unfinished transfer. The receiver prints the code. See [Resend](#resend). |

In a terminal, the sender draws its progress under the code:

```
in progress | [############------------------]  40% | 1 of 3 files shown | about 8 s left
space pauses | q stops
v15-L 488 B/frame x 8 fps = 3.8 KB/s | 46.3 KB in 98 frames (~12 s) | frame 40
     shown  docs/notes.txt (1.2 KB)
       52%  docs/report.docx (8.4 KB)
   waiting  docs/table.xlsx (6.1 KB)
```

- "Shown" means that every packet of that file was on the screen once. The sender cannot know what the receiver read.
- After all files were shown, the sender continues with repair frames. Each one replaces any lost frame.
- The file list needs free rows under the code. In a small window, only the first line stays.
- If the window is too small for version 15, a tip says how large it must be and how much more each frame then holds. It stays for 10 seconds.
- When you stop the sender, it says if every file was shown in full, and names the files that were not.

### recv

| Option | Default | Meaning |
|---|---|---|
| `-o, --out <dir>` | qrx-out | Folder to unpack into. |
| `--source <src>` | the camera, or a menu | `camera` (the first one), `camera:N`, `iphone`, `images:<dir>` or `video:<file>`. |
| `--list-cameras` | – | List capture devices and exit. |
| `--timeout <sec>` | none | Give up after this long, even when the source never opens or has gone silent. |
| `--max-size <size>` | 256M | Largest transfer to accept, unpacked: bytes, or a number with K, M or G, up to 4G. |
| `--force` | off | Replace files and folders of the same name in the output folder. |
| `--no-resume` | off | Keep no packets of an unfinished transfer. The next run then starts from zero. See [Resume](#resume). |
| `--save-picture <file.png>` | off | Keep one camera picture, renewed every 2 s, to see why no code is read. It shows everything in view, so check it before you share it. |
| `--json` | off | Print the result as JSON, errors included. |

Exit codes: `0` received and verified, `1` error (a wrong option included), `2` source ended before the transfer was complete, `3` timeout, `130` stopped with `q` or Ctrl-C. Files are written only when the transfer is complete and its hash matches. A run that fails can leave one hidden file with packets, see [Resume](#resume). With `--no-resume`, it leaves nothing behind.

Without `--source`, the receiver shows a menu if it finds several cameras on macOS. Choose with the arrow keys and Enter, or with a number. The menu leaves out screens and "Desk View" cameras. A script, or a run with `--json`, gets camera 0 and no menu.

`--source iphone` reads the camera list on macOS. It takes the first camera with "iPhone" in its name and skips the "Desk View" cameras. If that camera gives no picture, the receiver tries the next one. It prints the camera that it uses.

#### Progress

In a terminal, the receiver draws its progress in place. With `--json`, or when the error output is not a terminal, it draws nothing.

```
in progress | [##################------------]  62% | 3.4 KB/s | about 11 s left
frames 212 | decoded 180 | packets 75/120 | 25 s
space pauses | q stops
2 of 4 files received; gaps fill in when the transfer completes
  received  images/diagram.svg (1.4 KB)
  received  images/logo.png (11.9 KB)
       68%  images/photo.jpg (86.9 KB)
   waiting  images/spinner.gif (4.5 KB)
```

- The speed and the time left come from the new packets of the last 10 seconds.
- When no new packet arrives for 3 seconds, a line says so and says what the camera sees.
- Before the first frame, that line says if there is no QR code, or why the code in view is not usable.
- "Received" means that every packet of that file is here. The files reach the disk together, after the hash check.
- Extra packets repair lost ones, but they do not belong to one file. After a loss, a file can stay below 100% until the whole transfer completes.
- Small files that lie next to each other share one percentage.
- An older sender sends no file list. The receiver then shows only the overall bar.

#### Resume

The receiver stores each new packet in a hidden file, `.qrx-resume-…`, in the output folder. Only your user can open that file. If the run stops, run the same command again to continue.

- The same files at the same QR version continue the same transfer, also after the sender restarts. This needs a sender built from this version or later.
- A different QR version changes the packet size. The receiver then starts from zero.
- Any change to the files or to their order starts a new transfer.
- The receiver deletes the file after a success or a failed hash check. The file of a transfer that you give up stays until you delete it.
- The receiver does not follow a link at that path. It gives a warning and continues without the file.

#### Resend

While the sender runs, lost and damaged frames need no action. The receiver drops a damaged frame, and the repair frames of the sender replace it. The status line and the result count the damaged frames.

If the transfer stops before it is complete, the receiver lists the files that are not complete. It also prints a resend code, unless you used `--no-resume`:

```
0 of 2 files complete; still missing or in part:
       52%  archives/backup.tar.gz (5.6 KB)
       52%  archives/release.zip (40.9 KB)
to send only the missing part, add this to the same send command: --resend 3bc35862-832-27-0
```

1. On the receiving machine, run the same `recv` command again.
2. On the sending machine, run the same `send` command with the code:

   ```bash
   qrx send archives --resend 3bc35862-832-27-0
   ```

The sender then shows only new repair frames, 27 in this example and not all 57. It continues with more repair frames until you stop it.

- The code holds the transfer id, the packet size, the number of missing packets and the next unused repair packet.
- The sender takes the QR version from the code. The window must be large enough for that version.
- The sender refuses the code if a file, the order of the paths or an option changed. In that case, send everything again.
- A damaged frame counts as missing. Its content is not reliable, so the receiver cannot say which file it belonged to. That file shows as `partial` or `missing`.
- If every frame is good but the hash of the whole transfer is wrong, the receiver cannot find the bad part. It then needs the whole transfer again.
- With `--json`, the result has the code in `resend` and the state of each file in `files`: `received`, `partial` or `missing`. The state of the transfer is in `state`: `finished`, `stopped` or `error`. The number of damaged frames is in `codes_damaged`.

If a complete transfer fails its hash check and the source is a camera, the receiver collects it again. After 3 damaged transfers it stops with an error.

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
| `--source <src>` | the main screen | What reads the frames: `camera:N`, `iphone`, `images:<dir>` or `video:<file>`. |
| `--fps`, `--qr-version`, `--ec`, `--no-compress` | as for `send` | Sender settings. |
| `--timeout <sec>` | four passes plus 30 | Give up after this long, opening the source included. |
| `--keep <dir>` | – | Keep the files read back. Refuses names that already exist there. |
| `--json` | off | Print the result as JSON. |

Exit codes: `0` pass, `1` differences or an error, `2` stopped or incomplete, `3` timeout. Reading the screen is set up for macOS only.

## How the two-way app works

| Part | How |
|---|---|
| The app tells the kinds of code apart | Each code has its type in the first byte. The position on the screen has no effect. |
| Only the necessary files are sent | The sender shows a list with a SHA-256 for each file. The receiver skips the files that it has, and chooses from the others. |
| Only the missing part is sent again | The receiver reports the missing packets and the damaged files by itself. No resend code is necessary. |
| Both sides have the same state | A pause or a stop on one side reaches the other side. |
| "Finished" is certain | The sender is told when the files are checked and saved. |

`send`, `recv`, `selftest` and the iPhone camera will be removed after a real two-way transfer works in both directions. The [`qrx-develop` skill](.claude/skills/qrx-develop/SKILL.md) has the state of the work and the next steps.

## Use with an AI agent

Open this folder in Claude Code and say what you want in your own words. The project has three skills, and the agent loads the correct one by itself:

| Skill | Ask for example | What it does |
|---|---|---|
| `use-qrx` | "Send my notes folder to the other laptop" | Gives the commands for both machines, explains the result, and continues a stopped transfer |
| `qrx-camera-check` | "The receiver shows decoded 0" | Guides the first camera test and finds the cause from the output or the saved picture |
| `qrx-develop` | "What is next in qrx?" | Has the state, the decisions and the next steps for a code change |

`/transfer <path>` sends a path through a simulated camera, and `/check` runs the linter and all tests.

You start each live transfer yourself in a terminal, because it needs a visible window and a macOS permission.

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

Synthetic end-to-end tests, all in memory: pack data, produce the frame sequence, pass it through a faulty channel, read it back, unpack, compare. They cover every sample file on its own, every QR version with every error-correction level through real QR images, payloads from empty to 8 MB, 40 random folder trees with awkward names, and channels that lose up to 80% of frames, repeat, reorder and damage them.

The same command runs `tests/link.rs`. There, two complete engines exchange folders in both directions. The channel loses up to 80% of the codes and damages up to 50%. The tests also cover a pause, a stop, a restart, a blind camera, a third screen and hostile lists. `tests/session.rs` adds the choice of files, the status of each file and the kept packets.

```bash
make e2e
```

End-to-end tests drive the real binary: `send --frames-out` → `sim` → `recv` → `verify`. Every sample scenario runs under the `clean`, `lossy` and `camera` profiles: single image, PDF, archive and document; several files at once; folders; a project with dot folders and dot files; a dot folder on its own; edge files (empty, one byte, incompressible, all zeros); and the whole `samples/` tree. Further tests cover stdin, a lossy H.264 video round trip, failure cases, interrupts, and the live sender: it is run in a pseudo-terminal and its escape-sequence output is rebuilt into frames and decoded. `tests/app.rs` runs two binaries in two pseudo-terminals. Each one reads a picture of the other screen, and they link, send, pause, stop and continue.

```bash
make check
```

Runs all three, in about 3 minutes.

## Samples

`samples/` holds small files a developer typically moves around: images, PDFs, archives, documents, a small project with `.claude`, `.github`, `.vscode`, `.env`, `.gitignore`, and edge cases. [samples/README.md](samples/README.md) lists each one. Regenerate with `make samples`; the output is identical every time. The `.env` and `.claude` contents are inert fixtures.

## Live test

[docs/live-test.md](docs/live-test.md) is the step-by-step guide. It starts with a check of both laptop cameras. Then it covers five setups: a self-test, screen capture, a screen recording file, an iPhone as the camera, and two machines. It also explains the output, how to measure speed, and what to do when something does not decode.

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

- **Terminal**: the code must have no gaps between its lines. If you see gaps, set the line spacing to 1.0. A taller code without gaps is read as well as a square one. A smaller font fits a larger QR version.
- **Start low**: `--qr-version 15 --fps 8`. Raise one at a time while the receiver's "decoded" count keeps up with "frames".
- **Frame rate**: a 30 fps camera reads up to about 15 fps reliably. Above that some frames are missed, which costs time but never correctness.
- **Camera**: fill the picture with the code, keep it in focus, avoid glare. Raise the screen brightness in a bright room, and lower it in a dark room.
- **Density vs. rate**: if dense codes fail to decode, a lower version at a higher fps often moves more data.

## How it works

**Bundle.** Inputs are packed into a tar stream with fixed owner and time fields, then compressed with zstd unless that would make it larger. The payload is `"QRX1" | u16 length | JSON metadata | body`. The metadata holds the entries, the size, the SHA-256, the top-level names and a file list. The list gives the name, the size and the end offset in the body of each file. It is left out when the metadata is larger than 4 KB. Without the list, the names must fit in 512 bytes. To get the offsets, the compressor ends a block at a file end after every 8 KB or more of input. Named pipes and sockets are skipped, and inputs over 4 GB are refused before they are read.

**Fountain code.** The payload is cut into symbols and encoded with RaptorQ (RFC 6330). The sender shows the source symbols, then repair symbols without end. Any set of slightly more packets than the source count recovers the payload, so missed, repeated and reordered frames do not matter and no back-channel is needed. Payloads over about 6.5 MB at v20 are split into blocks; each round shows one packet of every block in a fresh random order, so a camera that misses frames at a regular beat cannot starve one block. Every 64th frame repeats a part of the metadata, so a receiver that joins late learns the size and names. A long file list needs more of these repeats.

**Frame.** The bytes inside one QR code:

| Bytes | Field |
|---|---|
| 0 | magic (high nibble `0xD`) and protocol version (low nibble) |
| 1–4 | transfer id, the first 4 bytes of the SHA-256 of the payload |
| 5–16 | RaptorQ transmission info, so a receiver can join mid-stream |
| 17–20 | RaptorQ block number and symbol id |
| 21… | symbol |
| last 4 | CRC-32 of the rest |

The two-way app uses version 3, which has two types of frame.

| Bytes | Data frame, 22 fixed bytes |
|---|---|
| 0 | `0xD3` |
| 1–4 | session number of the side that shows the code |
| 5 | low 6 bits: type of the object: idle, list, answer or batch; a batch also has its round and a mark for the last one. High 2 bits: bits 33 and 32 of the object length |
| 6–9 | object id, the first 4 bytes of its SHA-256 |
| 10–13 | low 32 bits of the object length in bytes; 0 in an idle frame |
| 14–17 | RaptorQ block number and symbol id |
| 18… | symbol |
| last 4 | CRC-32 of the rest |

The frame does not hold the RaptorQ transmission info. Each side computes it from the object length and the symbol length with `fountain::oti_for`. A frame whose length gives no valid transmission info counts as damaged. The symbol fills the code: a code of version 11 holds 299 bytes of file data, version 15 holds 498 and version 18 holds 696.

| Bytes | System frame, 55 bytes |
|---|---|
| 0 | `0xE3` |
| 1–4, 5–8 | session number of this side, and of the other side or 0 |
| 9 | state of the transfer |
| 10 | marks: paused, leaving, saw the other side leave |
| 11–12 | number of the last pause or continue, so the newer one wins |
| 13–16 | data frames read |
| 17 | result for the object in view: receiving, complete, damaged, saved or refused; `0xFF` if there is none |
| 18–38 | type and id of that object, packets held, packets needed, largest gap in one block, next repair packet |
| 39 | pictures that this side shows each second, times 2 |
| 40 | count of data places on this screen |
| 41 | codes in each place: 1, or 3 with colour |
| 42 | QR version of the data codes |
| 43–44 | count of picture clock shifts |
| 45 | pictures that the camera of this side gives each second |
| 46 | width of one square of the other screen, in tenths of a camera pixel |
| 47 | percent of the camera pictures in which each data place of the other screen was read |
| 48–49 | data frames read in each camera picture, times 10 |
| 50 | colour layers that gave a code, 0 to 3 |
| 51–54 | CRC-32 of the rest |

Bytes 39 to 44 tell what this side shows. Bytes 45 to 50 tell what its camera saw of the other screen in the last 2 s. `0xFF` in one byte, or `0xFFFF` in two bytes, means that the value is not known. A larger value becomes the largest one that fits. The small code of version 5 holds 84 bytes, so 29 bytes are free.

The engine checks the CRC before it uses the type. It ignores its own codes, codes of a third screen and codes from other apps.

RaptorQ repairs missing packets but not wrong ones, so the CRC drops any damaged frame before it reaches the decoder.

**Display.** Each character cell shows two modules using ` `, `▀`, `▄`, `█` in fixed black on white, so the terminal theme has no effect. Each frame is one write inside a synchronized update to avoid tearing.

**Receive.** zxing-cpp finds and decodes the codes. Up to four transfers are collected side by side, and the receiver follows one of them. It switches to another after 15 different frames of that one with nothing new from the current one, which means the sender was restarted. A still picture of an old code therefore changes nothing. If the source ends or time runs out first, a transfer that is already complete still counts, provided more of it was read than of the one followed. On completion the payload hash is checked and the bundle is unpacked; entries with absolute paths or `..` are refused before anything is written.

## Layout

| Path | Role |
|---|---|
| `src/payload/protocol.rs` | frame format, payload envelope |
| `src/payload/bundle.rs` | pack paths to tar, safe unpack |
| `src/payload/fountain.rs` | RaptorQ packet stream and assembler |
| `src/optics/render.rs` | QR matrix to terminal half-blocks or image |
| `src/terminal/app.rs` | two-way app: camera thread, keys and the live loop |
| `src/terminal/board.rs`, `src/terminal/checklist.rs` | two-way screen: places, texts and the choice of files |
| `src/terminal/guide.rs`, `src/terminal/picker.rs` | path prompt and menus |
| `src/terminal/tempo.rs` | pictures per second, colour, rate of the small code and picture clock of the two-way app |
| `src/terminal/control.rs` | states of a transfer, and the keys that pause and stop |
| `src/two_way/link.rs` | two-way engine: both directions, pause, stop, repeats |
| `src/two_way/log.rs` | log lines, speed and time left of the two-way app |
| `src/two_way/session.rs` | two-way session: engine, files, choice, status of each file, kept packets |
| `src/two_way/offer.rs` | two-way file list, comparison with a folder, choice and batches |
| `src/two_way/inbox.rs` | two-way saving, file by file |
| `src/sender/send.rs` | live sender and frame dump |
| `src/optics/source.rs` | frame sources: camera, image folder, video |
| `src/optics/decode.rs` | QR decoding |
| `src/optics/eyes.rs` | camera thread of the two-way app |
| `src/receiver/recv.rs` | receive state machine and loop |
| `src/terminal/progress.rs` | progress bar and file status in the terminal, for sender and receiver |
| `src/receiver/resend.rs` | resend code: what the receiver still needs |
| `src/receiver/resume.rs` | private file with the packets of an unfinished transfer |
| `src/checks/selftest.rs` | one-terminal self-test: send, read back, compare |
| `src/checks/sim.rs` | channel simulator |
| `src/checks/verify.rs` | tree comparison |
| `examples/gen-samples.rs` | builds `samples/` |
| `tests/synthetic.rs` | in-memory frame-sequence tests |
| `tests/link.rs` | two-way tests with two engines and a faulty channel |
| `tests/session.rs` | two-way tests with two sessions and real folders |
| `tests/app.rs` | two-way tests with two binaries in two pseudo-terminals |
| `tests/e2e.rs` | end-to-end tests of the one-way commands through the binary |
| `docs/live-test.md` | live test guide |
| `AGENTS.md` | rules for coding agents; each folder in `src/` has its own, with a `TODO.md` |
| `CLAUDE.md` | pointer that loads `AGENTS.md` in Claude Code |
| `devkit.toml` | settings of the documentation lints |
| `.claude/skills/` | skills for an AI agent, see [Use with an AI agent](#use-with-an-ai-agent) |
| `.claude/commands/` | `/check` runs the linter and all tests; `/transfer <path>` sends a path through a simulated camera |

## Limits

- `send` and `recv`: one transfer at a time, up to 4 GB and 1,048,576 packets; the receiver accepts 256 MB unless `--max-size` raises it. In practice the channel speed sets the limit.
- Nothing is encrypted. Any person or camera that sees the code can read the files.
- Camera input is a single stream; the receiver looks at every frame it is given.
- Not tested on Windows.
