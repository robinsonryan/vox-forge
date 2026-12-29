# Review: module "voice" (spoken slash commands and "slash paste")

Reviewed: `git diff a482e29..7e1b29a -- src README.md`, worktree HEAD `be73411`.
Verdict: **8 findings — 2 major, 6 minor.** No blocker. The matcher, the list refresh and the
clipboard handling are well built and well tested; the two majors are both ways for Enter to be
pressed where the first invariant says it must not be.

Suite in the worktree: `LIBCLANG_PATH=/usr/lib/llvm-18/lib harness gate -- cargo test --offline`
→ 397 passed, 0 failed, 1 ignored.

## How the findings were checked

No code in the worktree was edited. Probe tests were added to a copy of the sources at
`/tmp/claude-1000/s/134541153340/scratchpad/rv-voice` (files `src/voice_commands/rvprobe.rs`,
`src/voice_commands/list/rvprobe.rs`, and the `rv_*` tests at the end of `src/app.rs`) and run with

```
cd /tmp/claude-1000/s/134541153340/scratchpad/rv-voice
CARGO_TARGET_DIR=<worktree>/target PATH=/tmp/claude-1000/s/134541153340/scratchpad/rv-fakebin:$PATH \
  harness gate -- cargo test --offline rv_ -- --nocapture --test-threads=1
```

`rv-fakebin/ssh` is a shell script that stands in for `ssh` (it answers by host name: a good
listing, noise, exit 255, 560 KB of output, or a 30 s hang). Probe output is in
`/tmp/claude-1000/s/134541153340/scratchpad/rv-logs/20261229T185419Z-cargo-test.log` and
`…/20261229T190053Z-cargo-test.log`. Lines quoted below as "probe:" come from those logs.

Two things about my own run, so nothing is a surprise:
- The probe build shares the worktree's `target/` folder and for a few minutes replaced its test
  binary. The full suite was then run in the worktree itself (above), which rebuilt it from the
  worktree's sources.
- My first copy went into an existing scratch folder (`scratchpad/probe`, an older mirror of this
  worktree left by the build) and refreshed its `src/`, `README.md` and `docs/`. Its own files
  (`cal.rs`, `fuzz.rs`, `probe.rs`, `probe2.rs` and their binaries) were not touched.

## Findings

### 1 — MAJOR — `src/voice_commands/mod.rs:101` — line breaks in a dictation with "slash paste" are typed as Enter, also in terminals and with `--no-enter`

**Defect.** A dictation that has "slash paste" but no slash command keeps the line breaks the
cleanup puts in (`Spoken::line`, `None => text.to_string()`), and is then always typed
(`src/output/typing.rs:89-91`, which never asks `should_use_clipboard`). The same module states
that "a typed line break presses Enter" (`mod.rs:92`, and the plan's Decisions) and removes line
breaks for that reason — but only when there is a command. Ordinary dictation into a terminal is
pasted (`typing.rs:65-67`; every common terminal is in the default `clipboard_apps`), so until
now line breaks were harmless there.

**Failure scenario.** In kitty running Claude Code, the user says: "here's the error slash paste
first tell me what it means second fix it". The cleanup prompt's own LISTS rule
(`prompts/format_standard.txt`, "format as a numbered list with actual line breaks"; LINE BREAKS
does the same for "new paragraph") gives
`Here's the error, [[PASTE]].\n\n1. Tell me what it means.\n2. Fix it.`
Typed: "Here's the error, ", the paste, then Enter, Enter, "1. Tell me what it means.", Enter,
"2. Fix it." Claude Code gets the prompt in three pieces, the first one sent before the user has
finished. The same happens after `voxforge toggle --no-enter`: auto-enter is off, the typed line
breaks are not. Enter is no longer "once, at the very end".

**Evidence.** probe `rv_line_breaks_in_a_paste_dictation` (stub LLM returning the text above):
```
skip_enter=false delivered=[([Text("Here's the error, "), Paste, Text("\n\n1. Tell me what it means.\n2. Fix it.")], true)]
skip_enter=true  delivered=[([Text("Here's the error, "), Paste, Text("\n\n1. Tell me what it means.\n2. Fix it.")], false)]
with "slash details" in front: [Text("/details Here's the error, "), Paste, Text(" 1. Tell me what it means. 2. Fix it.")]
```
`grep -n "should_use_clipboard\|type_text" src/output/typing.rs` → lines 65-69 (ordinary path asks)
and 91 (segments never ask). The existing test `a_command_line_has_no_line_breaks` pins the
kept line breaks for text without a command (`"a\nb"` stays `"a\nb"`). Not run against a live
terminal: no wtype here; the "line break is Enter" premise is the module's own.

**Direction.** Every delivery made of segments is typed, so every one needs the one-line rule the
command path already has — at least when the focused app is one that ordinary dictation would
paste into. Add the test with a multi-line reply and `skip_enter`.

**Scope.** module.

### 2 — MAJOR — `src/voice_commands/mod.rs:123` — a sentence that starts with "Flash" or "Splash" plus a command word is entered as that command, including clear, exit, quit and logout

**Defect.** When the first word is "flash" or "splash", any exact command name after it makes a
clear match (`exact_match` at line 123 → `clear_command`), whatever follows and whichever command
it is. The built-in list is full of ordinary nouns (memory, model, cost, context, status, usage,
config, export, help, fast, run, review), and the four session-ending names are not excluded on
this path. The trigger word is by definition a guess, so this is a doubtful command that gets
Enter, and the four are reached without the user having said "slash" at all.

**Failure scenario.** The user dictates "Flash memory is cheaper than it used to be." (or "Flash
model pricing is lower…"). Typed and entered: `/memory is cheaper than it used to be.` — the
words "Flash memory" are gone and Claude Code opens the memory dialog. "Flash exit signs are
required by code." → `/exit signs are required by code.` + Enter ends the session; "Splash clear
water on it." → `/clear water on it` + Enter drops the conversation.

**Evidence.** probe `rv_parse_table` / `rv_misheard_slash_with_enter` (built-in list only):
```
"Flash memory is cheaper than it used to be." line="/memory is cheaper than it used to be." enter=true notices=[]
"Flash exit signs are required by code."      line="/exit signs are required by code."      enter=true notices=[]
"Splash clear water on it."                   line="/clear water on it"                      enter=true notices=[]
"Flash quit working after the update."  -> name "quit",   is_clear: true
"Splash log out of the site first."     -> name "logout", is_clear: true
```
The test `misheard_slash_needs_an_exact_name` covers only words that are not command names.

**Direction.** Keep "Splash details." working, but narrow what a misheard first word may do:
never the four exact-only names, and not when a whole sentence follows the name (or type it
without Enter and say so). The plan's rule ("only when an exact command name follows") was
written with "Flash sales are up" in mind and did not consider names that are everyday nouns.

**Scope.** module.

### 3 — MINOR — `src/voice_commands/mod.rs:110` — a filler before "slash" turns the command into ordinary text

**Defect.** Only the very first word is tested. "Um, slash compact." is ordinary text, although
the cleanup that runs next strips "um"/"uh" as non-words.

**Failure scenario.** The user says "um, slash compact". Typed: "Slash compact." as prose — and
entered where auto-enter applies — so Claude gets a chat message instead of the command.

**Evidence.** probe: `"Um, slash compact." -> cmd=None text="Um, slash compact." ordinary=true`;
`"Okay, slash clear." -> cmd=None … ordinary=true`; app probe: `ordinary=true line="Um, slash compact." enter=true`.

**Direction.** Skip the fillers the fallback cleanup already knows (`FILLER_REGEX`) before
looking for "slash". The plan says "first word"; it is silent on fillers.

**Scope.** module.

### 4 — MINOR — `src/voice_commands/mod.rs:219` — a guess can replace a correctly heard name with a look-alike, and a near-miss of a protected name is typed as a different command

**Defect.** From 60 % alike the heard word is replaced by a known name (line 226), and when the
best match is one of the four protected names the next-best other name is offered instead
(line 219). For short names 60 % is two letters out of five. Per-project and plugin commands are
left out of the list by design, so correctly heard names meet this.

**Failure scenario.** "Slash rename this session" types `/resume this session`; "Slash stats"
types `/status`; "Slash hello there" types `/help there`; "Slash logs out" (said: "log out")
types `/login out`. Enter is not pressed and a notice appears, but the notice names only what was
typed, not what was heard; the user has to delete the wrong name and type the right one.

**Evidence.** probe `rv_parse_table`:
```
"Slash rename this session" -> name "resume", is_clear: false, as_heard_line "/resume this session"
"Slash stats"               -> name "status", is_clear: false
"Slash hello there"         -> name "help",   is_clear: false
"Slash moral support"       -> name "model",  is_clear: false
"Slash logs out"            -> name "login",  is_clear: false, as_heard_line "/login out"
```

**Direction.** Type what was heard unless the look-alike is much closer than 60 % for its length,
and when the closest name is a protected one type the heard word, not the runner-up. Say the
heard word in the notice.

**Scope.** module.

### 5 — MINOR — `src/app.rs:714` — when a delivery step fails, or the paste shortcut setting is unusable, the dictation is not delivered and the user is not told where it is

**Defect.** `deliver` has no second route. That is right when a paste is pending (the clipboard
must not be replaced), but it also applies to a command with no paste at all, and an unusable
`paste_shortcut` drops the whole dictation before anything is typed (`typing.rs:83-88`) although
the module already knows how to leave a spot out, skip Enter and notify. The notification
carries only the error text. The words survive in `corrections.jsonl` (`app.rs:544-546` runs
after a failed delivery too), which is the only place to get them back.

**Failure scenario.** `paste_shortcut = "ctrl-shift-v"` (hyphens). "Here's the error, slash
paste, what does it mean?" → nothing is typed, a notification says the setting is invalid; the
first time the user learns of the typo is when a dictation disappears. Or wtype fails on the
paste key: "Here's the error, " is typed, " what does it mean?" never is.

**Evidence.** probe `rv_failed_delivery_has_no_second_route` (output whose segment delivery
fails): `calls: ["output_segments([Text(\"/spec the new calendar feature for the whole team.\")], enter=true)"]`
— one call, nothing after it; `logged: ["/spec the new calendar feature for the whole team."]`.
probe: `ctrl-shift-v: paste_ok=false`. No config check exists (`grep -n "fn validate" src/config.rs` → nothing).

**Direction.** Check the shortcut when the config is loaded or reloaded, or treat an unusable one
like an empty clipboard. For a delivery without a paste the ordinary fallback is safe. Otherwise
put the undelivered text, or where to find it, in the notification.

**Scope.** module.

### 6 — MINOR — `src/output/clipboard.rs:139` — a second parser for "modifier+key" strings beside the hotkey one

**Defect.** `Shortcut::parse` re-implements what `parse_hotkey` (`src/hotkey/listener.rs:119`)
already does for the hotkey setting, with a different set of accepted words. Lowest rung that
would have held: already in the codebase (`parse_hotkey` returns the modifiers and key; it needs
`insert` added and a "must have a modifier" check).

**Failure scenario.** In one config file `hotkey = "Meta+V"` is accepted and
`paste_shortcut = "meta+v"` is refused; `cmd+v` is the other way round. A refused shortcut ends
as finding 5.

**Evidence.** probe: `meta+v: paste=None hotkey_ok=true`; `cmd+v: paste_ok=true hotkey_ok=false`;
`ctrl+shift+insert: paste_ok=true hotkey_ok=false`.

**Direction.** One parser for both settings.

**Scope.** module (touches `src/hotkey/listener.rs` if the hotkey parser is the one kept).

### 7 — MINOR — `src/voice_commands/list.rs:297` — the cache file is written on the async runtime

**Defect.** `store_names` (`std::fs::write`, line 211) runs directly inside the spawned async
task, against the project rule of no blocking work on the runtime outside the output layer. The
read side two lines away is correctly moved to `spawn_blocking` (`publish`, line 344).

**Failure scenario.** No user-visible effect on a local disk (a few KB once an hour); on a slow
or hung data folder a runtime worker stalls for the length of the write.

**Evidence.** `grep -n "fetch_names\|store_names(" src/voice_commands/list.rs` → 295-297:
`fetch_names(host).await.and_then(|names| store_names(&paths.cache, host, names))`.

**Direction.** Write through `spawn_blocking` or `tokio::fs`.

**Scope.** module.

### 8 — MINOR — `src/voice_commands/list.rs:234`, `src/output/typing.rs:89` — two guarded paths have no test that would fail if the guard went

**Defect.** (a) No test ever runs `fetch_names`: the time limit, the size limit, the kill on
timeout and the exit-code rule are exercised only through `names_from_listing` on a string. The
one test that reaches the refresh uses a host that is refused before ssh starts
(`list.rs:478-480`). (b) "A failed step gets no Enter" rests on the `?` in the loop at
`typing.rs:89-99`; only the pure `steps()` and "an invalid shortcut returns an error" are
tested, so changing `?` to log-and-continue would pass the suite. Also untested, and fine today:
a corrupt cache file, and a reload while a fetch is running.

**Evidence.** The behaviour is right today — probes with the stand-in `ssh`:
```
fetch ok:      Ok((2, ["alpha", "beta"]))
fetch garbage: Ok((4, ["ok-name", "-rf", "sneaky", "bare"]))   ($(id), ../ and escape-coloured lines dropped)
fetch exit255: Err("… no command names from ssh (exit code Some(255))")
fetch big:     Err("… (exit code None)") in 117 ms      (560 KB listing)
fetch slow:    Err("… ssh took too long") in 10.002 s    (pgrep afterwards: no process left)
first publish: 3 ms after start, 33 names, while the host hangs
```
`grep -n "fetch_names" src/voice_commands/list.rs` → definition and one call, no test.

**Direction.** Let the test name the program to run (a script in a temp folder is enough, as the
probe shows), and give `output_segments` a seam so a failing step can be staged.

**Scope.** module.

## The invariants

1. **Enter only on a clear match — broken in two places, holds elsewhere.** Broken by finding 2
   (misheard first word plus any exact name, the four included) and finding 1 (typed line breaks
   act as Enter mid-way, also under `--no-enter`). Holds for: an unclear command
   (`app.rs:681-689`, test `an_unclear_command_is_typed_without_enter`); an ignored paste
   (`app.rs:690-697`, test `an_empty_clipboard_leaves_the_spot_out_without_enter`); a failed step
   (`typing.rs:89-99` returns before `Step::Enter` — by reading, see finding 8); `--no-enter` for
   auto-enter itself (`app.rs:678`, only ever lowered afterwards); the four protected names on
   the "slash" path (`near_match` skips them at line 219 and counts them as runner-up; probes
   "Slash logs out", "Slash ex it" → exact, tests for clean/clears/exits/quite). An empty list
   right after start types the name without Enter.
2. **Ordinary dictation unchanged — holds.** With no "slash paste" pair `mark_pastes` returns the
   transcript byte for byte, `text_as_heard` returns `None`, `line` returns the text, and
   `output_text` is called as before (`app.rs:535-537`). In `format_transcript` the paste rule is
   a no-op without a marker and the marker count is 0 = 0. Tests:
   `dictations_are_delivered_and_logged_with_the_marker` (cases 2 and 3),
   `paste_rule_is_added_only_for_a_marker`, and the 397 passing.
3. **Clipboard contents never typed, sent, logged or stored — holds.** The only new clipboard
   read is `has_text` (`clipboard.rs:222-241`): type names on Wayland; on X11 the text is
   fetched, tested for emptiness and dropped. A paste is key presses only. `deliver` never calls
   `paste_text`. The LLM, the log and the corrections file see `[[PASTE]]`
   (`text_of_markers_alone_never_reaches_the_llm`, `dictations_are_delivered_and_logged_with_the_marker`).
4. **No dictated words lost — holds, with two dents.** Arguments, text around pastes, a lost
   marker and an LLM timeout all keep the words (tests `short_arguments_are_kept_as_heard`,
   `segments_follow_the_spoken_order`, `a_lost_marker_uses_the_local_cleanup`; the timeout path
   shares the fallback). Dents: a guess replaces the heard name (finding 4), and after a failed
   delivery the words exist only in the corrections file (finding 5).
5. **Remote listing cannot run anything unintended, block, or admit unvalidated text — holds.**
   The host is one argument after `--` (stand-in ssh log:
   `-T -o BatchMode=yes -o ConnectTimeout=5 -- <host> find -L .claude/skills .claude/commands -maxdepth 2 -name '*.md'`),
   hosts starting with `-` or holding whitespace are refused, the remote command is a constant.
   Output: see the probes under finding 8. Cache: probe `rv_corrupt_or_hostile_cache` — truncated
   JSON, empty file, wrong shape → no remote names; a file with `../x`, `a b`, an escape sequence
   and an empty name → only `ok` and `clear` listed. `current()` is a channel read and never
   waits. Not findings: `ssh_args` accepts `dev;id` and `$(id)` (never passes a local shell;
   OpenSSH 9.6 here refuses such names); a line outside `.claude/` ending in `commands/x.md` is
   read as name `x` (only the last path parts are checked; the name filter still applies).

## The six dimensions

1. Security and correctness — findings 1, 2; invariants 3 and 5 hold.
2. Simplification — nothing over-built; `Step`, `Delivery`, `ListPaths` each carry a test seam.
3. Abstraction — `Box<dyn TextOutput>` replaces a concrete type in `app.rs`, in line with the
   project rule; no speculative abstraction.
4. Reuse — finding 6. `normalise`, `word_ranges`, `core`, `starts_with_term` are reused, not copied.
5. Test integrity — tests assert behaviour (removing the protection, the lead rule, the marker
   count check or the clipboard check each fails a named test); gaps in finding 8; the line-break
   test pins the behaviour behind finding 1.
6. UX and wording — notices are plain; no visual surface was added, so light/dark and width do
   not apply. Findings 3, 4, 5.

## Set aside

- The real ssh call against a real host — out of scope: no host here; the plan marks it open. Checked with a stand-in only.
- Live desktop behaviour (wtype pressing the shortcut, `wl-paste --list-types`, whether 100 ms is enough before the next text and Enter after a large paste, what `ctrl+shift+v` does outside terminals) — out of scope: no display, wtype or wl-paste; the plan marks it open. The fixed 100 ms wait is the part most worth watching in that check.
- Real-voice transcripts (the tests rest on 13 synthetic clips) — out of scope: the plan says so.
- A transcript that already starts with "/" ("/clear") or writes "Slash-paste" with a hyphen takes the ordinary path — not judged: no evidence either engine writes these.
- "slash paste" inside prose ("copy slash paste the config") pastes the clipboard — out of scope: the plan says "anywhere". Worth a README line.
- A sentence starting with the verb "Slash" plus a command word ("Slash cost by half") runs the command — out of scope: the plan's first-word rule.
- Auto-enter now reaches terminals for these dictations, where ordinary dictation is pasted without Enter — out of scope: the plan and README say so.
- Whether the built-in name list matches the installed Claude Code — not judged: cannot be checked from the repository; the effect of a missing name is finding 4.
- The hourly timer has no test — out of scope: one `sleep` in a `select!`; the plan says so.
- X11 clipboard check reads the text and drops it — out of scope: the plan's stated exception; ruled within invariant 3.
- `paste_wayland` / `paste_x11` keep the old clipboard in memory to restore it — belongs to the existing output layer, not this diff; not reachable from command or paste deliveries.
- `type_wayland` passes text to wtype without `--` (text beginning with "-") — belongs to the existing output layer, unchanged by this diff; not judged without wtype.
- The settings window has no controls for `[voice_commands]` — out of scope: the plan asks for config, README and CLI only.
- `voxforge commands` prints the list when the feature is off, and silently omits a host that was never refreshed — out of scope: the plan asks for names and sources only; a rough edge.
- Hand-written edit distance beside `strsim` in the lock file — not a finding: `strsim` is not a direct dependency and the function is 14 lines.
- Spoken file paths; plugin and per-project commands — out of scope: the plan's non-goals.
- The loud-room warning change — judged, solid: `capped_threshold_is_loud_only_within_5_db_of_the_noise_floor` covers both sides of 5 dB.
- Database and light/dark standing rules — not applicable: no store, no visual surface.
- `docs/plans/reviews-voice/voice.codex.engine.json` (untracked, appeared during this review) — not mine, not read, not touched.
