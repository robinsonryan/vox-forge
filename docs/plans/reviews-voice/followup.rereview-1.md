# Re-review, round 1: module "followup" (paste keys and inline slash commands)

Reviewed: `git diff 88e9c65..a734779 -- src README.md docs/plans/voice-slash-commands.md`, against
findings 1-6 in `followup.findings.json`. Worktree at `5bc6f3c`.

Verdict: **6 addressed, 0 not addressed, 1 new** (minor).

## How it was checked

No code in the worktree was edited. The probes ran in a copy,
`/tmp/claude-1000/s/134541153340/scratchpad/followup-rereview1-K9pj` (`src/voice_commands/rr.rs`, and
tests named `rr_*` in `src/app.rs` and `src/platform/virtual_keyboard.rs`). No real key was pressed:
this machine has no display and `/dev/uinput` is root-only. `wtype`, `wl-copy` and `wl-paste` were
stand-ins that write their arguments to a file.

| Run | Result | Log in `~/output/harness/gate-logs` |
|---|---|---|
| Full suite in the worktree | 424 passed, 0 failed, 1 ignored | `20261229T210117Z-cargo-test.log` |
| Probes (cases, late failure, real output layer) | ran | `20261229T211316Z-cargo-test.log` |
| Random check, corrected comparison | 0 words lost | `20261229T211945Z-cargo-test.log` |

The "LOST" lines in the 21:13 log come from a mistake in the probe (it treated "Um" and "/x"
unevenly). The 21:19 run replaces that part.

## The findings

**1 — addressed.** `src/voice_commands/mod.rs:235` (`path_parts`) and `:497` (`keeps_spoken_parts`).
Probe: "open src slash config slash app dot rs", "look at dot claude slash agents slash reviewer dot
md" and "open src slash config slash app.rs" stay as spoken. `a_spoken_path_keeps_its_cleanup`
(`src/app.rs`) shows that the LLM gets those words and that "Open src/config/app.rs" is typed. "the
import slash export feature" is still "/export", as ruled, and the reply "Import/export" is now
accepted, so the cleanup is kept.

**2 — addressed.** `src/app.rs:796` (`paste_or_type`). Probe with the real `TypingOutput`, a pretend
Wayland session and no uinput access, two dictations into kitty: `wtype [First line. Second line.]`
both times, no Enter, and one notification: "The text was typed instead of pasted. Pasting needs
access to /dev/uinput. See "Pasting on Wayland" in the README." The refusal has tests now.

**3 — addressed.** `src/voice_commands/mod.rs:195` (`inline_match`), `:225`, `:341`. All the sentences
of the finding stay as spoken (`an_inline_command_does_not_reach_into_the_next_sentence`).

**4 — addressed.** The old check is gone from `src/platform/linux.rs`; `src/main.rs:147-151` adds the
real result to the same report. Probe here: "Permission denied (os error 13). Pasting needs access to
/dev/uinput. See "Pasting on Wayland" in the README."

**5 — addressed.** `README.md:411-427`. The rule gives access to uinput alone; the `input` group is
now only in the separate, optional Escape section, with its cost. `udevadm verify` accepts the rule
(systemd 255), and `73-seat-late.rules` on this machine acts on the `uaccess` tag. The rule was not
installed, so the access itself is not proven.

**6 — addressed.** `src/platform/virtual_keyboard.rs:119` (`character_key`) asks `evdev`.
`every_key_of_a_shortcut_is_registered_and_escape_is_not` covers all 36 characters.

## The invariants after the fixes

1. **Full shortcut or nothing.** Holds. `wtype` is still used only for plain text and `-k Return`
   (`src/output/typing.rs:139, 241`). Without uinput nothing is pressed. The order of the key events
   and the release after a failure are unchanged. For a release that itself fails, see finding 7.
2. **Only "slash" + an exact name; ordinary text unchanged.** Holds. 120,000 random dictations against
   the code before the fix: 77,973 without "slash" came back unchanged, and none has more inline
   commands than before (5,833 have fewer: paths and sentence ends). The leading command differs in 17;
   the five printed are all "slash slash. paste ...": it was `/`, now it is `/slash`, and neither presses
   Enter.
3. **No words lost or typed twice.** No words lost: 0 of the random dictations. **Typed twice: does not
   hold when the paste fails after "v" went down: finding 7.**
4. **"Slash wait what? Slash talk slash paste".** Holds: `/wait-what /talk `, then the paste; the
   leading command is clear, so Enter follows.
5. **Starts and dictates without `/dev/uinput`.** Holds, also into `clipboard_apps` (finding 2).
   `access_issue()` returns the reason and does not stop the start.

## New finding

### 7 — MINOR — `src/app.rs:796` — a paste that fails late is typed a second time

**Defect.** `paste_or_type` types the text after any paste error. `virtual_keyboard::press` also
returns an error when only a release failed, after Ctrl+V was pressed. The app has then pasted already.

**Scenario.** Wayland, uinput works, focused app in `clipboard_apps`. Writing "v up" or "Ctrl up" to
the virtual keyboard fails. The app pastes "One.\nTwo.", then "One. Two." is typed after it. If the
failed event was "Ctrl up", Ctrl can still be down while the text is typed, so letters can act as
shortcuts. The notification says "typed instead of pasted".

**How likely.** Rare: a write to a virtual keyboard that worked a few milliseconds earlier must fail.
Shown with stand-ins only. Before the fix the same error led to a second paste, so the doubling is
not new; typing as the second step is.

**Evidence.** `20261229T211316Z-cargo-test.log`:
```
VK failing=2 err=true v_with_ctrl_was_pressed=true delivered=[(KEY_LEFTCTRL, true), (KEY_V, true), (KEY_LEFTCTRL, false)]
VK failing=3 err=true v_with_ctrl_was_pressed=true delivered=[(KEY_LEFTCTRL, true), (KEY_V, true), (KEY_V, false)]
LATE deliveries=["output_text \"One.\\nTwo.\" enter=true", "output_segments [Text(\"One. Two.\")] enter=false"]
```

**Direction.** Type only when the paste failed before the key went down. After that, report the error
and type nothing. Scope: module.

## Set aside

- Typing that fails only at Enter: `type_or_paste` (`src/app.rs:829`) pastes the whole text again, and
  the notice says "The text could not be typed" although it was (probe: `wtype -k Return failed`).
  Older behaviour with the same cause as finding 7; out of scope, best fixed with it.
- Text that starts with "-" ("--release", "-5 degrees") cannot be typed on Wayland: the real `wtype`
  answers "Missing argument to ..." and stops, because `type_wayland` passes the text without `--`.
  Older, in a function the fix did not touch; but without uinput there is no second way, so such a
  text does not reach the app and a notification says so. Out of scope, a small fix.
- "cd tilde slash .claude slash agents", with the dot written by the engine, still gives "/agents": the
  dot is read as the end of a sentence. The reply check now accepts "~/.claude/agents", so the cleanup
  is kept. Out of scope; whether the engine writes ".claude" was not checked.
- "use slash (talk)" gives "/talk)": the opening bracket is dropped. Older; out of scope.
- Real key presses, the udev rule on a real desktop, and the live LLM: not run, as ordered; they stay
  open in the plan.
