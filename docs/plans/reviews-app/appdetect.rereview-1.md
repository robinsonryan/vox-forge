# Re-review 1: module "appdetect" (fixes to findings 2-9)

Reviewed: `git diff 2c796cb..d87ef5d -- src README.md docs/plans/app-detection.md`, read-only checkout at `d87ef5d`.
Verdict: **8 addressed, 0 not addressed, 0 new.** Finding 1 stays declined; nothing new was seen that bears on it.

## How it was checked

Scratch copy of `d87ef5d` in `/tmp/claude-1000/s/134541153340/scratchpad/fable-appdetect-rr1/` (own target directory), with
`LIBCLANG_PATH=/usr/lib/llvm-18/lib`.

- Suite, unchanged: `harness gate -- cargo test --offline` → 453 passed, 0 failed, 1 ignored
  (`20261229T235743Z-cargo-test.log`). `cargo fmt --check` exits 0.
- **Twenty deliberate breaks, one at a time**, each followed by the unit tests (`tools/run.py`, results in `logs/base.out`):
  18 caught, 2 survived. The two survivors are ruled on under Set aside.
- **Probes**: the first review's probes of the watcher plus a new one that runs the whole dictation path with a saved
  config of the previous version (`20261230T001623Z-cargo-test.log`, 8 passed).
- **Real binary**, `vox-forge test context` in seven stand-in sessions, `HOME` and runtime folder in the scratch directory.

No keys were pressed and no other machine was contacted. My first probe run hung on a double lock in my own probe code; I
stopped that process by its PID and corrected the probe.

## Findings

| # | Result | Where | What shows it |
|---|---|---|---|
| 2 | addressed | `src/app.rs:247`, used at `:606` | Using the title for terminals again fails `the_title_of_a_terminal_does_not_pick_the_formatting_mode`. So does never using the title, which keeps the Gmail tab on email. Probe: for Ghostty and COSMIC Terminal, six titles ("Fix the mail import", "slack teams signal discord", ...) give the LLM exactly the standard prompt |
| 3 | addressed | `src/config.rs:675` | Every terminal the finding named is now matched (probe `is_terminal`); names that only resemble one are not (`chrome-rio-Default`, `Scenario`, `org.gnome.Boxes.Devel`). Dropping one default fails `terminals_are_known_by_their_app_ids` |
| 4 | addressed | `src/context/cosmic.rs:268`, test `:813` | Keeping the windows on reset, not resetting, not pausing, and stopping after a refused connection each fail `the_watcher_forgets_pauses_and_connects_again` |
| 5 | addressed | `src/output/clipboard.rs:78`, `src/output/typing.rs:54` | Fixed Ctrl+V on the clipboard path, the default keys for "slash paste", and a look-up made before the copy each fail a test. The order copy, look up, press, restore is the same as before the refactoring |
| 6 | addressed | `src/context/linux.rs:129`, test `:402` | Answering "unknown" without the protocols fails the new test; asking X while still connecting fails four |
| 7 | addressed | `src/app.rs:1597` | Swapping the two setting names fails the test |
| 8 | addressed | `src/context/cosmic.rs:295` | Real binary without `WAYLAND_DISPLAY`: `wayland-0` is used, a lone `wayland-1` is not (unknown after 3 s). Restoring the scan fails `only_the_named_socket_or_wayland_0_is_used` |
| 9 | addressed | `src/context/cosmic.rs:123` | A closed window is unknown at once; keeping it until the next update fails two tests |

## What must still hold

- **Title never reaches the LLM: holds.** Adding the title to the app name in the dictation path fails
  `the_window_title_never_reaches_the_llm`. The fix adds no other use of the title.
- **Paste keys: hold.** `App::paste_keys` is unchanged and still called right before the press. Giving an unknown app the other
  keys fails `each_app_gets_its_own_paste_keys`.
- **Ghostty and COSMIC Terminal: hold.** Probe, whole path: standard prompt, typed and not pasted, auto-enter allowed, for every
  title tried.
- **Gmail tab in Chrome: holds.** Email mode for `google-chrome` and `chrome-abc-Default`, with Ctrl+V.
- **Watcher thread: holds.**
  - 18 malformed or unexpected inputs, no panic.
  - Reconnect attempts at 3.0, 6.0 and 9.0 s; 0 CPU ticks in 7 s without a socket.
  - App forgotten 1.1 ms after the connection is lost, known again 1.2 ms after it returns.
  - 20,000 windows opened and closed: none kept, memory flat. 500 windows closed with no update after them: 0 kept (500 before
    the fix).
- **Old configs load: holds.** A file with the previous 19-entry `terminal_apps` written out loads, and both of Ryan's terminals
  behave as above. That list replaces the default, so it does not gain the new terminals; the README says so.
- **The rewritten tests hide nothing.**
  - The two closed-window tests now assert "unknown" right after the close, which is stricter than before, and still check that
    the next focused window takes over.
  - The socket test and the reload test are also stricter. All four fail on the matching break above.

## Set aside

- Survivor 1: `process_audio` calling `resolve_mode` with the title directly instead of `formatting_mode`; the new test calls the
  helper itself. Not a finding: `cargo clippy -- -D warnings` then stops with "method `formatting_mode` is never used", and the
  code is right today.
- Survivor 2: an empty pause closure in `FocusWatcher::start`. Not a finding: clippy stops with "constant `RECONNECT_PAUSE` is
  never used", and the probe measures the real 3 s.
- `cargo clippy --all-targets -- -D warnings` fails on `StubOutput` ("more than 3 bools", `src/app.rs:1055`). Out of scope: the
  struct is the same in `2c796cb`; plain `cargo clippy` does not reach it.
- On Sway, Hyprland and X11 a terminal's title no longer picks code mode either ("nvim main.rs" in foot is now standard). Out of
  scope: it follows from the recorded ruling, and the README states it.
- A window with no app id still has its title used for the mode. Out of scope: unchanged, and neither of Ryan's terminals is one.
- Real key presses and the five checks on little-lenovo: not run, by rule. They belong to the on-device check.
