# Re-review, round 2: module "followup" (no double delivery, leading dash)

Reviewed: `git show 4e1bed4` (`src/output/typing.rs`, `src/platform/virtual_keyboard.rs`), against finding 7
in `followup.findings.json` and the first two lines under "Set aside" in `followup.rereview-1.md`. The two
source files are the same at the reviewed HEAD, `6023de7`.

Verdict: **3 addressed, 0 not addressed, 0 new**. (Finding 7 and the two set-aside items.)

## How it was checked

No code in the worktree was edited and no real key was pressed. The probe ran in a copy,
`/tmp/claude-1000/s/134541153340/scratchpad/followup-rereview2-1HTg` (test `rr_end_to_end` in `src/app.rs`).
It uses the real `App`, `TypingOutput`, `paste_wayland` and `press`. Stand-ins replace the uinput device
(it can fail any chosen event, and lists the keys still held when it is dropped), `wtype`, `wl-copy` and
`wl-paste`.

| Run | Result | Log in `~/output/harness/gate-logs` |
|---|---|---|
| Full suite in the worktree | 425 passed, 0 failed, 1 ignored | `20261229T212553Z-cargo-test.log` |
| Probe on the fixed code | ran; output in `rr-head.log` in the copy | `20261229T213204Z-cargo-test.log` |
| Probe with the Enter fix undone | the text is delivered twice, so the probe does see the defect | `20261229T213747Z-cargo-test.log` |

## The items

**Finding 7 — addressed.** `src/platform/virtual_keyboard.rs:69-76` and `:152-165`: only a failed press is
an error now. Clipboard app, one dictation, Ctrl+V is events 0-3:

| Failing events | What the app got |
|---|---|
| V up, Ctrl up, or both | one paste, nothing typed |
| Ctrl down, or V down | no paste, typed once |
| V down and Ctrl up | no paste, typed once, after the device was replaced |

**Enter fails after typing — addressed.** `src/output/typing.rs:71` and `:137`. With `wtype -k Return`
failing, the text is typed once, nothing is pasted, and no false "could not be typed" notice appears.

**Text that starts with "-" — addressed.** `src/output/typing.rs:256`. The real `wtype` 0.4 (from the Ubuntu
package, no display) answers "Missing argument to --release" without `--`. With `--` it accepts
"--release" and "-5 degrees" (also after `-d 3`) and gets as far as connecting to the display.

## The invariants

- **Never delivered twice after it reached the app; typed when the paste did not.** Holds on Wayland for a
  failed key event and a failed Enter (table above). For X11 see Set aside.
- **No key stays held.** Holds. Every release is still tried after a failure. If one fails, the device is
  dropped before `press` returns, so before anything is typed. Closing a uinput device makes the kernel
  release its keys; that part is known kernel behaviour, not run here. The next press made a new device
  and pasted in every case.
- **No deadlock on the keyboard lock.** Holds. `press` takes the lock once and calls nothing that takes it
  again; `is_ready` and `access_issue` let go of it before they return. Each press after a replacement ran.
- **"slash paste" never presses Enter after a failed paste.** Holds: with Ctrl down, V down, or V down and
  Ctrl up failing, the result is an error and no Return is sent. When only a release fails, the paste has
  happened and Return follows with no key held.
- **Rules.** No `unwrap()` in production code; the uinput code is still only in `src/platform`.

## Set aside

- X11: `paste_x11` (`src/output/clipboard.rs:112`) still returns an error when only the Ctrl release fails
  after V, so the text would be typed after the paste. The same defect as finding 7, by reading only. Out of
  scope: older, and outside the fix diff.
- Typing that fails halfway (X11 with a keystroke delay, or `wtype` stopping early): the whole text is then
  pasted after the part already typed. Older, by reading only; out of scope.
- `paste_wayland` does not look at the exit code of `wl-copy` (`src/output/clipboard.rs:54`): if it fails,
  Ctrl+V pastes the old clipboard and nothing is typed. Older, by reading only; out of scope.
- No test guards the Enter fix (with it undone, the whole suite still passes:
  `20261229T213727Z-cargo-test.log`) or the replacement of the device. A gap, not breakage; out of scope.
- A failed release drops the device 15-20 ms after V went down. A compositor that has not read the key by
  then could lose it, and the paste would count as done. Not shown, and it needs a failed write to a
  working device first; out of scope.
- A failed Enter is only in the log, without a notification. The text is visible in the app; accepted.
- Real key presses, a real uinput device and a real compositor: not run, as ordered.
