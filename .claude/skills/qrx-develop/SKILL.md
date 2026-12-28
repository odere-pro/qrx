---
name: qrx-develop
description: Continue the development of qrx with the current state, the decisions of the owner and the next steps. Use before changing qrx code, when asked what is next, what is done or why something works as it does, and for any work on the two-way link, the two codes on one screen, the frame format, the receiver safety rules, or the removal of the one-way commands.
---

# Develop qrx

`AGENTS.md` has the rules and the commands, and `src/AGENTS.md` has the map of the modules. This skill has the state and the next steps. Read `references/decisions.md` before you change a design.

## State

| Part | State |
|---|---|
| One-way `send` and `recv`, guided mode, states and keys | Works in tests with stored frames, a simulated camera and a pseudo-terminal |
| A real camera or a real screen | Not confirmed |
| Two-way engine: modules `link`, `offer`, `inbox`, and version 2 frames in `protocol` | Works in memory. No command uses it |
| Two-way terminal app | Not started |

This table can be old. Check `git log` and the code before you repeat it.

## Next steps, in this order

1. Get one real camera transfer in each direction, with the `qrx-camera-check` skill. Do not start step 2 before this works.
2. Build the terminal app: both codes on one screen, a camera thread, the checklist, two panes and a completion screen. `qrx` links and waits. `qrx <paths>` links and offers those paths.
3. Store the packets of an open batch on the disk with `resume::PacketFile`. Today they are lost if the receiver closes.
4. Remove `send`, `recv`, `selftest`, the resend code and the iPhone camera. Move each safety test to the new engine first. Keep `sim` and `verify`.
5. Use the feedback for speed: change the frame rate and the QR version to what the other side can read.
6. Update `README.md`, `docs/live-test.md` and these skills. After step 4, `use-qrx` has wrong commands until you change it.

## Two-way screen

- The data code is on the left, and the system code is at the top right with the text below it.
- Version 15 needs a window of about 126 x 43, and version 10 about 104 x 32. These sizes are calculated, not tested.
- New files are ticked. The same files show "already here". Different files show "replace?" and are not ticked.
- A pause and a stop act on both sides.

## Finish a change

1. Add a test that fails without the change.
2. For a safety rule, break the rule once and see its test fail.
3. Run `/check`.
4. If a command, an option or a message changed, update `README.md`, `docs/live-test.md` and the `use-qrx` skill in the same change.
