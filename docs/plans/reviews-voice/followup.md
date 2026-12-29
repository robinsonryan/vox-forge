# Review: followup (paste keys and inline slash commands)

Reviewed: `git diff 4b73145..73eb303 -- src README.md`, worktree at `09f4b65` (the later merge only
raises the LLM time limit). Read-only; nothing committed. No real key was pressed and nothing was
sent to another machine.

**Verdict: 6 findings — 2 major, 4 minor.** The key-press code and the inline replacement are sound
in themselves. The two majors are side effects: a spoken "slash" used as a separator now breaks the
cleanup of the whole dictation, and one output path stops delivering text when `/dev/uinput` is not
available.

## How the invariants were checked

Existing tests: `LIBCLANG_PATH=/usr/lib/llvm-18/lib harness gate -- cargo test -- voice_commands
virtual_keyboard app::tests format::prompt output::` — exit 0, 99 passed
(`~/output/harness/gate-logs/20261229T202412Z-cargo-test.log`).

Reviewer scratch tests, in a copy of the sources (never in the worktree):
`/tmp/claude-1000/s/134541153340/scratchpad/followup-review-3193570/src/voice_commands/scratch_review.rs`,
plus tests appended to `src/app.rs` and `src/platform/virtual_keyboard.rs` of that copy. Logs:
`20261229T203320Z`, `20261229T203932Z`, `20261229T204056Z` in the same gate-logs folder.

1. **A paste presses the full shortcut or does nothing; never a bare letter on Wayland; modifiers
   never stay down.** Holds in the code, up to the kernel.
   - `grep -rn wtype src`: `wtype` is left only in `src/output/typing.rs` for plain text and
     `-k Return`; no call passes a modifier.
   - Pretend Wayland session without uinput access (`WAYLAND_DISPLAY=wayland-review-none`, this
     machine has `crw------- root root /dev/uinput`): `can_paste=false`, and
     `Shortcut::press -> Err(Platform("cannot use /dev/uinput: Permission denied (os error 13)"))`.
     Nothing else is tried.
   - `a_paste_without_a_keyboard_is_left_out_without_enter` passes: spot left out, one notice, no
     Enter. `all_keys_are_released_after_a_failure` passes for a failure at each of the six events.
   - At exit: the device belongs to the open file. Rust opens it close-on-exec, so the sidecar
     started later does not inherit it; when the daemon ends, the kernel removes the device and
     releases its keys. Reasoned from the kernel's behaviour, not run.
   - Not proven here: that a desktop delivers the keys to the focused window (see Set aside).
2. **Inline replacement only for "slash" + an exact known name; nothing else changes; Enter and the
   leading command are unaffected.** Holds as worded. `mark_commands` uses `exact_match` only
   (`src/voice_commands/mod.rs:195`). In 200,000 random dictations every one without a "slash" word
   came back unchanged. `delivery` (`src/app.rs:713`) reads only the leading command and the paste
   state. `exact_only_commands_have_no_near_misses` passes. What an exact match does to the rest of
   the dictation is findings 1 and 3.
3. **No words lost.** Holds. Random check: 200,000 dictations built from "slash", command words,
   "paste", ordinary words, punctuation and line breaks; 20,215 with inline commands, 10,042 with
   pastes. Putting "slash name" and "slash paste" back and comparing letter by letter, at the parse,
   the typed line and the segments: 0 differences, once leading commands matched by similarity are
   left out (older behaviour, see Set aside). `a_lost_inline_command_uses_the_local_cleanup` passes,
   including one lost command of two.
4. **The virtual device cannot disturb other input.** Holds. It registers 41 keys (4 modifiers, 36
   letters and digits, Insert; scratch output `PERM registered keys: 41`), no Escape (existing test),
   no pointer. The Escape watcher opens only devices that have Escape (`src/output/typing.rs:171-183`).
5. **The daemon starts and dictates without `/dev/uinput`.** Start holds: `is_ready()` returned
   `false` without a panic on `Permission denied`, and `run_daemon` only logs. Typed dictation and
   commands hold. **It does not hold for apps in `clipboard_apps`: finding 2.**

## Findings

### 1 — MAJOR — `src/voice_commands/mod.rs:195` — "slash" as a separator breaks the whole dictation

**Defect.** Any "slash" before a command name becomes ` /name`, also when the speaker means a
separator ("src slash config", "import slash export"). The cleanup then joins it as it always did
("src/config"), the reply check (`keeps_spoken_parts`, line 393; pattern at line 52) no longer finds
a `/config` at the start of a word, and the whole dictation is typed with the local cleanup instead.

**Scenario.** Code mode, built-in names only. Heard: "open src slash config slash app dot rs".
- Before this change the LLM got the words unchanged and "Open src/config/app.rs" was typed.
- Now the LLM gets "open src /config slash app dot rs". If it answers "Open src/config/app.rs", that
  is refused and **"Open src /config slash app dot rs."** is typed. If it obeys the new rule and
  answers "Open src /config/app.rs", that is typed: a path with a space in it.
- Same for "the import slash export feature" -> "The import /export feature." and "look at dot
  claude slash agents slash reviewer dot md" -> "Look at dot claude /agents slash reviewer dot md."

Names that hit this: `config`, `agents`, `hooks`, `memory`, `model`, `plugin`, `status`, `context`,
`export`, `logout`, `review`, `run`, `init`, `help`, `usage`, and every skill name. The plan accepts
"slash cost by half" -> "/cost by half"; it does not mention that the rest of the dictation loses its
cleanup. The plan lists spoken file paths as a non-goal; this is not new path support but a loss of
what code mode did before (`prompts/format_code.txt`, "FILE PATHS").

**Evidence.** Scratch test `scratch_spoken_separator_slash` with a fixed-reply LLM, log `20261229T203320Z`:
```
APP commands_on=false heard="open src slash config slash app dot rs" reply="Open src/config/app.rs" typed="Open src/config/app.rs"
APP commands_on=true  heard="open src slash config slash app dot rs" sent=["...open src /config slash app dot rs..."] reply="Open src/config/app.rs" typed="Open src /config slash app dot rs."
APP commands_on=true  ... reply="Open src /config/app.rs" typed="Open src /config/app.rs"
APP commands_on=true  heard="the import slash export feature" reply="The import/export feature." typed="The import /export feature."
SEP "open src slash config slash app dot rs" -> inline=["config"] reply_inline=[] kept=false
```
The live LLM was not called; both of its possible answers are shown.

**Direction.** Do not mark "slash name" where "slash" joins two things: a word right before it with
no pause, or "dot", "tilde" or another "slash" next to the name. Decide the rule with Ryan, since it
narrows "anywhere". Scope: module.

### 2 — MAJOR — `src/output/typing.rs:65` — without uinput, text for a `clipboard_apps` app is not delivered

**Defect.** On Wayland, when the focused app is in `clipboard_apps` (default: kitty, alacritty, foot,
gnome-terminal, cosmic-term) and `/dev/uinput` cannot be used, `output_text` returns the error from
`paste_wayland` (`src/output/clipboard.rs:27`). `App::output_text` (`src/app.rs:772-776`) then tries the
same paste again. The text is never typed, though typing with `wtype` needs no uinput.

**Scenario.** Sway or Hyprland (the window is recognised there), stock permissions (`/dev/uinput`
root-only), default config. Every ordinary dictation into kitty ends with the notification "Error:
Output failed: Output error: Pasting needs access to /dev/uinput. See the README." and nothing in the
terminal. Before this change that path pressed Ctrl+V with `wtype`. On COSMIC the window is usually
not recognised, so the text is typed and this is not met.

**Evidence.** Scratch test `scratch_clipboard_app_without_uinput`, log `20261229T204056Z`:
```
NOKB can_paste=false
NOKB TypingOutput::output_text(kitty) -> Err(Output("Pasting needs access to /dev/uinput. See the README."))
NOKB notifications: ["VoxForge: Error: Output failed: Output error: Pasting needs access to /dev/uinput. See the README."]
```
No test covers this path; the plan says it needs a desktop, but the refusal does not.

**Direction.** When the shortcut cannot be pressed, type the text and say once why it was not
pasted. Word the notice once ("Error: Output failed: Output error:" is three labels), and keep the
first failure in it when typing failed for another reason. Add the test. Scope: module.

### 3 — MINOR — `src/voice_commands/mod.rs:195` — a command is read across the end of a sentence

**Defect.** The name is looked for in the four words after "slash", through any punctuation or line
break. A sentence that ends in "slash" and a next sentence that starts with a command word merge.

**Scenario.** "Use a forward slash. Run it again." -> "Use a forward /run it again."

**Evidence.** Scratch test `scratch_sentence_end_between_slash_and_name`, log `20261229T203320Z`:
```
SENT "Use a forward slash. Run it again." -> text="Use a forward /run it again."
SENT "It ends with a slash. Help me fix that." -> text="It ends with a /help me fix that."
SENT "Type a slash, review the diff, and commit." -> text="Type a /review the diff, and commit."
SENT "Put it after the slash.\nStatus is green." -> text="Put it after the /status is green."
```
**Direction.** For a command that is not first, stop at ".", "?", "!", "," or a line break after
"slash". Scope: module.

### 4 — MINOR — `src/platform/linux.rs:137` — two uinput checks at start, and the older one is wrong

**Defect.** `run_daemon` already reports uinput access through `check_permissions`
(`src/main.rs:147`), eight lines above the new `is_ready()` call. That check calls a root-only device
writable (any write bit counts), so it says nothing, and its fix (`usermod -aG input` plus a rules
reload) lacks the udev rule the README now gives. The new code knows the real answer and does not
feed it.

**Scenario.** Stock machine: the log has no permission report and no fix line, only "No virtual
keyboard: ... Permission denied".

**Evidence.** Scratch test `scratch_permission_check_vs_real_access`, log `20261229T203320Z`:
```
PERM open /dev/uinput: Some(Os { code: 13, kind: PermissionDenied, ... })
PERM check_permissions uinput issues: []
PERM is_ready: false
```
**Direction.** One report: let the permission report use the real result and point to the README
section. Scope: cross-module (`src/platform/linux.rs` is not in this diff; the brief has no ownership
table).

### 5 — MINOR — `README.md:414` — the setup gives more access than the feature needs

**Defect.** The rule hands `/dev/uinput` to the `input` group and adds the user to it. That group can
also read every keyboard, so every program of the user can then record keystrokes. The README says
so, but the feature needs only uinput.

**Evidence.** `grep -n "99-uinput\|usermod\|Then restart" README.md` -> lines 414, 415, 418. Not run:
needs root.

**Direction.** Offer a rule that grants uinput alone: a group of its own, or `TAG+="uaccess"` in a
rules file numbered below 73 (to be checked on the machine). Scope: module.

### 6 — MINOR — `src/platform/virtual_keyboard.rs:26` — the key table repeats what evdev has

**Defect.** The 36-line `CHARACTERS` table maps letters and digits to key codes. The installed
`evdev` crate does this: `Key::from_str("KEY_V")`. Lowest rung that holds: an installed dependency.
No user sees it.

**Evidence.** Scratch test `scratch_table_equals_from_str`: "TABLE all 36 entries equal
Key::from_str".

**Direction.** Build the key from `KEY_` + the upper-case character. Scope: module.

## The six dimensions

1. Security and correctness: findings 1, 2, 3, 5. No secrets or dictated text in new log lines or
   notices. Typed names come from the validated list. No authorisation surface.
2. Simplification: finding 6. `press` has one unreachable `else` (the keyboard is always there after
   `keyboard()`); it is the price of having no `unwrap()`.
3. Abstraction: clean. `can_paste` follows the existing `clipboard_has_text` seam; `name_words` has
   two callers. The brief names no stack constitution.
4. Reuse: finding 4.
5. Test integrity: the new tests state expected values by hand and would fail if the feature broke.
   Missing: the refusal in the clipboard path (finding 2). Empty, malformed and many-part inputs to
   `parse` are covered by the existing tests and the random check; concurrent and unauthorised do not
   reach it.
6. UX and lexicon: no screen. Notices: finding 2. The README matches the behaviour.

Project rules: no `unwrap()` added; the uinput code is in `src/platform`; no database; the only new
blocking calls are in the output layer and one short open at start.

## Set aside

- The paste arriving in a focused window on COSMIC (device accepted as a keyboard, keys in order
  after the text typed by `wtype`): out of scope, real keys may not be pressed; stays open in the plan.
- A keyboard created after start (access granted later): the first press waits 300 ms; whether that
  is always enough: not judged, needs a desktop.
- The measured LLM figures (60 of 60 with the instruction): out of scope, nothing may be sent out.
- X11 keeps enigo: as specified; not run on an X11 desktop.
- Other keyboard layouts: out of scope, a documented limit in the README.
- The Windows and macOS stand-in for the virtual keyboard: not compiled here.
- Ordinary dictation keeps its line breaks, so "new line, slash clear" types `/clear` at the start
  of a line and Enter follows: older behaviour of ordinary dictation; out of scope, worth a decision.
- A spoken correction that removes a command ("slash talk, scratch that") fails the count check and
  gets the local cleanup: out of scope, the same accepted rule as for pastes.
- The `clipboard_apps` path presses Ctrl+V, which the terminals in the default list do not treat as
  paste: older behaviour, belongs to the output module.
- After a failed key press the dictated text stays on the clipboard: older behaviour, unchanged.
- "slash by status harness" runs `/status-harness` with Enter (a similar-name match takes in a stray
  word): belongs to the earlier voice-commands module; found by the random check.
- The brief has no scout findings and no ownership table: reviewed without them.
