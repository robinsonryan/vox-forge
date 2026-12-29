# Review: dictation (silence calibration + word list)

- Worktree: `.claude/worktrees/wordlist`, branch `feature/wordlist`
- Reviewed commit: `42e130a96611cdf411568b4691dbdff6efe163ea`
- Diff: `git diff 94af0b5..HEAD -- src prompts README.md` (13 files, +781 / -104)
- Requirements: the two ledgers in `docs/plans/calibration-and-wordlist.md`

**Verdict: 8 findings, all MINOR. No blocker, no major.** The calibration fix and the
cancel fix are sound: the threshold cap holds on every path, and every way a recording
ends leaves the capture stopped. The spelling pass is safe on non-ASCII input and never
loses or reorders letters. What it does not do is leave every ordinary word alone: two
shapes of term rewrite ordinary speech (findings 1 and 2), and that is the part of the
brief's third invariant that does not hold.

## How this was checked

- Read the whole diff plus the code it calls (`src/state.rs`, `src/format/fallback.rs`,
  both LLM providers, the settings tabs that edit the same config).
- Ran the 24 tests that bear on the findings through the gate, not the full suite (the
  host is busy and no finding needed more):
  `LIBCLANG_PATH=/usr/lib/llvm-18/lib harness gate -- cargo test -- apply_terms strip_transcript simple_text_gets_capitalized noise_floor calibration threshold_is recalibrated_message stop_reason import_skips recording_cancel`
  gave `24 passed; 0 failed; 315 filtered out`, exit 0.
- Probed the pure functions outside the repository. Each probe is built by copying line
  ranges out of the worktree source with `sed`, so the code under test is the
  repository's own, then compiled with `rustc --edition 2024 -O`. Nothing in the
  worktree was edited. The probes are in
  `/tmp/claude-1000/s/134541153340/scratchpad/probe/` (`probe.rs`, `probe2.rs`,
  `fuzz.rs`, `cal.rs`); that folder is temporary, so every output a finding relies on is
  quoted below.
- Not exercised: the real microphone and the LLM (the brief rules both out).

## The four invariants

### 1. The auto-calibrated threshold never exceeds the configured maximum: holds

The threshold is written at exactly four places
(`grep -n "shared_threshold.set\|SharedThreshold::new" src/app.rs`):

| Site | Path | Value |
|---|---|---|
| `src/app.rs:156` | startup | `calibrate(...)` when auto-calibration is on, otherwise the manual config value |
| `src/app.rs:226` | recalibrate command | `calibrate(...)` |
| `src/app.rs:244` | config reload, auto-calibration on | `calibrate(...)` with the new config |
| `src/app.rs:248` | config reload, manual | the manual config value (uncapped by design) |

All three automatic paths go through one helper (`src/app.rs:37`), which ends in
`Calibration::new` (`src/audio/vad.rs:42-49`): `(noise floor + margin).min(max)`.
Probe (`cal.rs`), default margin 10 and maximum -48:

```
speech all through: threshold -48.0, capped true
no audio: floor -40.0, threshold -48.0, capped true
floor NaN margin 10 max -48: threshold -48 capped false
floor -30 margin 1000 max -48: threshold -48 capped true
floor -30 margin 10 max NaN: threshold -20 capped false
```

So whatever is heard during the sample, including nothing at all, the result is at most
the maximum. The only bypass is a hand-written `silence_threshold_max_db = nan` in the
config file (set aside, line 11).

Two limits on what this proves, neither a defect in the diff:

- Whether -48 dB is low enough for speech peaking at -35 dB rests on the plan's replay
  measurement (longest false silence 1.85 s against the 3 s default timeout). It cannot
  be reproduced here (set aside, line 2).
- A config reload that arrives during a recording skips recalibration, as it did before
  the diff (set aside, line 3).

### 2. After every way a recording ends, the capture is stopped and `recording` is None: holds, by reading only

`recording` is set at one place (`src/app.rs:352`) and taken at two (`:368`, `:410`).
`RecordingHandle::stop` (`src/audio/capture.rs:303-305`) clears the recording flag before
it does anything that can fail, so the stream callback is back to filling the pre-roll
buffer and the calibration sample even when `stop` returns an error.

| How it ends | Event | What the state machine returns | What `run_daemon` does |
|---|---|---|---|
| hotkey | released / toggle | stop | `:368` takes the handle and stops it |
| silence | silence timeout | stop | same |
| max length | max duration | stop | same |
| cancel | cancel pressed | notify "Cancelled" | `:410` takes the handle and stops it (the fix) |
| start fails | (start) | start | `:354-362` never stores a handle |
| stop fails | (stop) | stop | handle already taken at `:368`; flag already cleared |

Recalibration needs `recording` to be None (`:220`) and the callback in idle mode; both
are true after each row.

**The other senders of the notify command are not harmed.** The state machine also
returns it for "Recording too short" and "No speech detected", but only the call at
`src/app.rs:321` has its return value matched. The calls that can produce those two
(`:391`, `:502`) discard it
(`grep -n "handle_event" -B1 src/app.rs`), and because the pipeline is awaited inline,
the loop only ever sees the state machine in Idle or Recording. So the notify arm is
reached by one thing: cancel during a recording. The price of that is recorded in set
aside, line 5.

No test covers any of this (finding 8).

### 3. The spelling pass: byte-safe and lossless for letters; "never changes ordinary words" does not hold

Holds:

- **Non-ASCII and byte slicing.** Every slice offset comes from `char_indices`, a
  `trim_*` call, or a suffix match on valid UTF-8, and the replaced range always
  contains at least one letter or digit. Fuzz (`fuzz.rs`): 400,000 random texts over an
  alphabet of ASCII, accented letters, `ß`, `İ`, CJK, ligatures, combining marks, emoji,
  NBSP, zero-width space, BOM, curly quotes, em dash and ellipsis, with terms derived
  from the text's own word runs:
  `fuzz ok: 400000 cases, 111054 changed, no panic, letters/digits and newlines preserved`.
- **Never loses or reorders text.** The same run checked that the letters and digits of
  the output, lowercased, equal those of the input in the same order, and that the
  number of line breaks is unchanged.
- **Size.** 2.2 MB of text against 500 terms takes 1.08 s; a real transcript is a few
  kilobytes.

Does not hold: findings 1 and 2. Punctuation inside a matched run is dropped by design;
the cases where that looks wrong are in set aside, line 8.

### 4. No dictated text is lost between transcription and output: holds for what the diff added, with one narrow exception

The corrected transcript is the single value handed to the state machine, the LLM, every
fallback call and the correction log (`src/app.rs:494-503`, `:462-475`). The exception is
tag stripping when the cleaned text itself begins or ends with the tag (finding 4). The
fallback formatter also changes a term at the start of a dictation (finding 3). Three
older ways to lose text on this path are untouched by the diff and listed in set aside
(lines 6 and 7).

## Findings

### 1. MINOR: an ordinary word is rewritten when it differs from a term only by punctuation

- `src/dictionary.rs:125-128` (the one-word guard), `:160-165` (`normalise`)
- Scope: module
- **Defect.** The guard that protects a single ordinary word only fires when the heard
  word and the term differ in case alone. Matching ignores all punctuation, so an
  apostrophe in the heard word, or a dot or hyphen inside the term, makes the pair "not
  case-only" and the word is replaced.
- **Scenario.** With `ITS` in the list, every "it's" becomes "ITS". With `Roberts` in the
  list, "Robert's proposal" loses its apostrophe. With `a.m.` in the list, "I am going"
  becomes "I a.m. going". This happens in raw mode too, where no LLM pass can undo it.
- **Evidence** (`probe.rs`, `probe2.rs`):

  ```
  CHANGED  "I think it's fine" + ["ITS"] -> "I think ITS fine"
  CHANGED  "I'd like to go" + ["ID"] -> "ID like to go"
  CHANGED  "we're done and she'll come" + ["WERE", "Shell"] -> "WERE done and Shell come"
  CHANGED  "that is Robert's proposal" + ["Roberts"] -> "that is Roberts proposal"
  CHANGED  "tell us about it" + ["U.S."] -> "tell U.S. about it"
  CHANGED  "I am going at 5 pm" + ["a.m.", "p.m."] -> "I a.m. going at 5 p.m."
  same     "its fine" + ["ITS"] -> "its fine"
  ```

  The last line shows the guard working when only case differs. No existing test has an
  apostrophe in the heard text.
- **Direction.** Treat an apostrophe inside a heard word as part of the word, so a
  contraction or possessive never equals a term without one. For a term with punctuation
  inside it, decide whether a plain lowercase word may match at all; the tested cases
  that must keep working are "harnessdev" to "harness-dev" and "harness-dev" to
  "HarnessDev".

### 2. MINOR: ordinary words that happen to spell a term when joined are rewritten

- `src/dictionary.rs:83-86` (run search), `:125-126` (the guard applies to one-word runs only)
- Scope: module
- **Defect.** A run of two to four ordinary words that concatenates to a term is always
  replaced. This is the join rule working as specified, and it is what turns "CC stake"
  into "CCStake"; it also cannot tell that apart from ordinary speech. Nothing warns
  when such a term is added or imported.
- **Scenario.** Add the product name `Workday`, then dictate "my work day was long": the
  output is "my Workday was long". Add the surname `Goodman`: "he is a good man" becomes
  "he is a Goodman". An acronym such as `ISA` rewrites every "is a". The terms in the
  plan's own examples do not collide, so nothing is wrong today; the exposure grows with
  the list.
- **Evidence** (`probe.rs`, `probe2.rs`):

  ```
  CHANGED  "my work day was long" + ["Workday"] -> "my Workday was long"
  CHANGED  "he is a good man" + ["Goodman"] -> "he is a Goodman"
  CHANGED  "this is a test" + ["ISA"] -> "this ISA test"
  CHANGED  "As a result we left" + ["Asa"] -> "Asa result we left"
  CHANGED  "please sign up today" + ["Signup"] -> "please Signup today"
  CHANGED  "we may be late" + ["Maybe"] -> "we Maybe late"
  ```
- **Direction.** This needs a decision more than a patch, because the rule is the
  feature. Options: join only when at least one heard word is a fragment (a single
  letter, or shorter than some length); a per-term "exact only" marker; or a warning
  from `dict add`, `dict import` and the settings tab when a term splits into shorter
  common words. Whatever is chosen, the Dictionary tab's help text
  (`src/ui/tabs/dictionary.rs:23-27`) still says terms are "injected into the
  transcription prompt" and says nothing of the rewrite; the README does describe it.

### 3. MINOR: in raw mode or when the LLM is down, a lowercase term at the start of a dictation is capitalised again

- `src/format/fallback.rs:33` (capitalise first character), reached from `src/app.rs:523`, `:557`, `:565`, `:569`
- Scope: module
- **Defect.** The spelling pass exists so that terms come out right "when the LLM times
  out or mode is raw". Those are exactly the paths that run the fallback formatter, and
  it upper-cases the first character of the text without knowing about terms.
- **Scenario.** Formatting mode raw, list contains `ddev`. Dictate "D dev restart". The
  spelling pass gives "ddev restart"; the fallback outputs "Ddev restart." The same
  happens to `harness-dev`, `gRPC` ("GRPC"), `iPhone` ("IPhone") whenever the term is the
  first word.
- **Evidence.** By reading: `format_fallback` calls `capitalize_first`, which upper-cases
  the first `char`. The existing test `simple_text_gets_capitalized_and_punctuated`
  (`format_fallback("hello world") == "Hello world."`) passed in the gate run above. The
  spelling half is the repository's own test: `apply("run D dev quality", &["ddev"])`
  gives `"run ddev quality"`.
- **Direction.** Let the fallback skip capitalisation when the text begins with a term
  spelled as listed, or apply the spelling pass after the fallback as well as before.

### 4. MINOR: tag stripping removes a tag the speaker dictated

- `src/format/prompt.rs:96-98`
- Scope: module
- **Defect.** The opening and closing tags are stripped independently, so a reply that
  merely begins with `<transcript>` or ends with `</transcript>` is treated as an echo
  of the wrapper.
- **Scenario.** Working on this very feature in a code editor, dictate "close it with
  the closing transcript tag". The LLM writes `Close it with </transcript>` and the
  output is `Close it with`. When the LLM does echo the wrapper around such text the
  result is correct; it is the no-echo case that loses the tag.
- **Evidence** (`probe.rs`):

  ```
  "Close it with </transcript>" -> "Close it with"
  "<transcript> is the opening tag" -> "is the opening tag"
  "Use <transcript> and </transcript>" -> "Use <transcript> and"
  "<transcript>\nUse <transcript> and </transcript>\n</transcript>" -> "Use <transcript> and </transcript>"
  ```

  The existing test asserts that a lone closing tag is stripped
  (`strip_transcript_tags("a\n</transcript>") == "a"`); no test has a reply that
  mentions the tags.
- **Direction.** Strip only when the reply both starts with the opening tag and ends
  with the closing one. If a lone echoed closing tag was really seen during measurement,
  keep that case only when the tag sits on a line of its own.

### 5. MINOR: the new first paragraph of every prompt contradicts the correction and backtrack rules

- `prompts/format_standard.txt:1` against `:20` and `:27`; the same pair in
  `prompts/format_code.txt:1`/`:20`/`:27`, `prompts/format_chat.txt:1`/`:9`/`:11`,
  `prompts/format_email.txt:1`/`:5`
- Scope: module
- **Defect.** The opening paragraph says "Keep every sentence and clause ... never
  summarize, shorten or drop any of it". The rules below say "discard the clause before
  the cue" and "Remove the most recent complete sentence before the command". Both are
  absolute; the prompt does not say which wins.
- **Scenario.** Dictate "We should target Q3. Scratch that. Let's aim for Q2." A model
  that obeys the opening paragraph keeps all three sentences. The plan's measurement
  table covers names and whether dictations were answered or dropped; it does not show
  a backtrack or "no wait" clip, so this is unmeasured.
- **Evidence.** `grep -n "COURSE CORRECTION\|BACKTRACK\|^TRANSCRIPT:\|Apply all standard cleanup" prompts/*.txt`
  lists the lines above. The LLM cannot be run here, so the effect on output is not
  shown.
- **Direction.** Name the exception in the opening paragraph ("except where the
  correction and backtrack rules below say to remove text") and add one backtrack clip
  and one "no wait" clip to the measured set.

### 6. MINOR: when calibration hears nothing, the user is told the room is loud

- `src/audio/capture.rs:219-222` (fallback floor of -40 dB), `src/audio/vad.rs:47`, `src/app.rs:51-55` and `:60-68`
- Scope: module
- **Defect.** With no audio captured, the fallback floor plus the default margin is
  -30 dB, which is above the maximum, so the result is flagged as capped. The log warns
  "Room is loud" and the recalibration notification says the same.
- **Scenario.** The microphone is unplugged or its stream has died. The user clicks
  Recalibrate Mic and reads "Mic recalibrated: threshold -48.0 dB. The room is loud, so
  you may need the hotkey to stop recording." The room is silent; the microphone is the
  problem.
- **Evidence** (`cal.rs`):
  `no audio: floor -40.0, threshold -48.0, capped true -> "Mic recalibrated: threshold -48.0 dB. The room is loud, so you may need the hotkey to stop recording."`
- **Direction.** Carry "nothing was measured" out of the noise-floor call as its own
  outcome, and word the log line and notification for it ("no sound from the
  microphone"), instead of passing a made-up floor through the loud-room check.

### 7. MINOR: a word file saved with a byte-order mark imports a broken first line

- `src/dictionary.rs:196` and `:206-211`
- Scope: module
- **Defect.** The byte-order mark is neither whitespace nor a letter, so it survives
  `trim`, and a `#` that follows it is not at the start of the line.
- **Scenario.** A list saved as "UTF-8 with BOM" (Windows PowerShell 5 and Excel both
  write one). If the first line is a comment, the whole comment is imported as a term.
  If it is a term, the term is stored with an invisible character in front, looks
  normal in `dict list`, and that character is typed into the document each time the
  term is applied.
- **Evidence** (`fuzz.rs`):

  ```
  BOM line: "\u{feff}# Names, one per line."
  BOM term: "\u{feff}Pennywise"
  BOM applied: "ask \u{feff}Pennywise now"
  ```

  The first line shows the comment returned whole by `without_comment`.
- **Direction.** Drop a leading U+FEFF from the file content before splitting it into
  lines. The server's own `words.txt` on Linux has none, so this does not affect the
  case the import was built for.

### 8. MINOR: nothing fails if the cancel fix or the two pipeline call sites are removed

- `src/app.rs:408-417` (cancel stops the capture), `:494-497` (spelling pass in
  `transcribe`), `:544-550` (wrap and strip around the LLM call); `src/dictionary.rs:387-489`
- Scope: module
- **Defect.** The plan marks these "by reading". The suite has no test that drives the
  daemon loop or the pipeline with stand-in providers, so deleting the cancel fix, the
  `apply_terms` call or the `wrap_transcript` call leaves every test green. Separately,
  the spelling pass slices by byte offset and none of its tests contains a non-ASCII
  character, and no test sends it a large input. Both hold today (the fuzz and timing
  under invariant 3) but nothing in the repository pins them.
- **Scenario.** A later refactor of the notify arm drops the `recording.take()`; the
  microphone stays in recording mode after a cancel, recalibration is refused, and the
  suite still passes.
- **Evidence.** `sed -n 628,650p src/app.rs`: the only pipeline test,
  `app_constructs_with_defaults`, checks a function-pointer type and the fallback window
  detector. `grep -n "handle_event" -B1 src/app.rs` shows the loop is the only caller
  whose command is acted on. `run_daemon` builds its own `AudioCapture`
  (`src/app.rs:144`), which needs a real device.
- **Direction.** `transcribe` and `format_transcript` take boxed provider traits, so a
  stub speech engine and a stub LLM that records what it was sent would pin both call
  sites. For the cancel path, move the per-command handling behind something a test can
  drive without a microphone. Add two or three accented, CJK and emoji cases to the
  spelling-pass tests.

## The six dimensions

1. **Security and correctness.** A local single-user desktop app: no authorisation
   surface, no new network call, no new secret. The corrected transcript is printed to
   stdout exactly as the raw one already was. Correctness: findings 1 to 4, 6, 7.
2. **Simplification.** Nothing over-built. The calibration sample, the `Calibration`
   value and the three small helpers in `app.rs` each replace duplicated inline code.
   The code prompt repeats the standard rules verbatim instead of composing them; a
   test fails on drift, so the cost is contained (set aside, line 16).
3. **Abstraction.** No new trait or layer. One helper serves the three calibration
   paths, as the plan asked.
4. **Reuse.** The noise floor reuses the detector's RMS and dB helpers; the import
   command reuses the existing import function. No parallel word list was added.
5. **Test integrity.** The new unit tests assert behaviour and none is tautological;
   the burst test in particular would fail under the old median. Gaps: finding 8, and
   the missing cases named in findings 1, 4 and 7.
6. **UX and wording.** Notification, CLI and README text is plain and matches what the
   code does, except findings 2 (stale tab help) and 6. The settings window is a
   desktop egui app and was not walked (set aside, line 13).

Project rules: no `unwrap()` or `expect()` in the non-test lines of the diff, no
blocking sleep left in async code, no platform or provider type outside its place,
tests inline (`git diff 94af0b5..HEAD -- src | grep "^+" | grep "unwrap()\|\.expect(\|thread::sleep"`
matches test code only).

## Set aside

Requirements in the plan that the diff does not implement:

1. Replacing volume detection with a speech-detection model, and switching the engine
   for in-engine word boosting: out of scope, the plan excludes both.
2. Whether -48 dB is low enough (the plan's replay: longest false silence 1.85 s against
   a 3 s timeout): out of scope, it cannot be reproduced without the recordings and a
   microphone. Note for the owner: the settings slider lets the silence timeout go down
   to 1.0 s (`src/ui/tabs/transcription.rs:104`), below the plan's own 1.85 s figure.
3. Config reload picking up list changes: no code was needed and none was written; read
   and confirmed (`src/app.rs:272`, both uses read the list per dictation). Out of
   scope as a change. One edge on the same path: a reload that arrives during a
   recording skips recalibration silently (`src/app.rs:240`), so the threshold keeps its
   previous value, which is a manual one if the reload switched manual to automatic.
   Out of scope: the skip predates the diff.

Behaviour looked at and not judged:

4. The daemon loop still waits out the 2 s calibration inline, so a hotkey press during
   startup, recalibrate or reload is handled late and speech beyond the 500 ms pre-roll
   is lost. Every reload recalibrates when auto-calibration is on, and reload is now the
   documented way to apply a word-list change. Out of scope: unchanged behaviour (it was
   a blocking sleep before). Candidate follow-up: recalibrate on reload only when an
   audio setting changed.
5. After a too-short recording, an empty transcription or a speech-engine error, the
   tray stays on "Processing" and the "Recording too short" / "No speech detected" /
   error notifications are never shown, because those commands are discarded
   (`src/app.rs:391`, `:502`, `:508`). Out of scope: predates the diff
   (`git show 94af0b5:src/app.rs` has the same calls). It is also why the cancel fix
   cannot harm them.
6. The fallback formatter deletes "kind of", "sort of", "you know" and "I mean" wherever
   they occur (`src/format/fallback.rs:42`), so raw mode loses real words. Out of scope:
   not in the diff. It does break the fourth invariant on the raw path.
7. An empty LLM reply, or one cut off at the providers' fixed `max_tokens: 1024`, is
   output as it is with no fallback (`src/app.rs:549-553`,
   `src/providers/llm_anthropic.rs:72`, `src/providers/llm_openai.rs:96`). Out of
   scope: the providers are not in the diff and the default 120 s recording fits; the
   settings slider allows 300 s.
8. A matched run drops punctuation inside it, and an em dash, an ellipsis character or
   a closing quote or bracket does not stop a run
   (`"tail" Scale` becomes `"Tailscale`; "tail — scale" becomes "Tailscale"). Out of
   scope: it needs the words on both sides of the mark to spell a term. A lowercase
   multi-word term also lowers a sentence-initial capital ("Ward council met" becomes
   "ward council met"); that is the stated rule, the term's spelling wins.
9. The real microphone at stream start. The noise floor is the eighth-quietest of forty
   windows, so 400 ms of digital silence anywhere in the sample gives a floor of
   -100 dB and a threshold of -90 dB, at which silence never stops a recording
   (`cal.rs`: `400 ms of zeros then -64.5 dB room: floor -100.0, threshold -90.0`;
   350 ms gives the correct -54.5). The old code read the last 500 ms and was immune to
   a silent start; a microphone muted for the whole sample gave the same -90 dB before
   and after. Out of scope: whether the device delivers zeros when the stream opens
   cannot be tested here. Check on the first real run that the startup log's noise
   floor matches a later recalibration.
10. No limit on the size of an imported file or on the list sent in the prompt. Out of
    scope: the list is curated by hand and the prompt join predates the diff.
11. `silence_threshold_max_db = nan` disables the cap. Out of scope: it takes a
    hand-written `nan`, and no config value is validated anywhere today.
12. Two writers of the config file: `dict import` from the CLI while the settings
    window is open, then Save in the window, discards the imported terms. Out of scope:
    the same is true of every CLI config edit before the diff.
13. The settings window was not walked as a user: it is an egui desktop app, it is not
    in the diff, and no display is driven here. Its stale help text is in finding 2.
14. Recalibrate in manual mode replaces the manual threshold with a capped automatic
    one. Out of scope: unchanged, and it is the action the user asked for.
15. "Added 1 terms." from `dict import`. Not worth a finding.
16. The code prompt carries a verbatim copy of the standard rules, kept in step by a
    test. Not a finding: the test fails on drift.
17. The full suite was not re-run. Out of scope for this pass: the brief asks to run
    only what a finding needs. The filtered run reported 339 tests in the binary (24
    run, 315 filtered out) against the brief's 338.
18. `docs/plans/voice-slash-commands.md`: a later build, out of scope per the brief.
19. Other files in this folder (`dictation.codex.*`) belong to another reviewer and
    were not read.

## Verdict

8 findings, all MINOR, all inside this module. Invariants 1 and 2 hold. Invariant 3
holds for byte safety and for letters; ordinary words are rewritten in the two shapes of
findings 1 and 2. Invariant 4 holds for the code the diff added apart from finding 4.
