# Re-review, round 1: dictation

- Worktree: `.claude/worktrees/integration`, branch `feature/dictation-integration`, at `033881d` (no source change since `2d22e9a`)
- Fix diff: `git diff 4d99381..2d22e9a -- src README.md`
- Scope: findings 1, 2, 3, 4, 6, 7, 8, 9, 10, and the merge of the other machine's work (`fea6ae1`)

**Verdict: 8 addressed, 1 not addressed, 2 new.** All three open items are minor. The threshold cap, the
recording lifecycle and `toggle --no-enter` hold. The spelling pass has two regressions, both from
the rewritten guards in `match_run`.

## How this was checked

- Tests, through the gate: `cargo test -- apply_terms strip_transcript noise_floor calibration threshold recalibrated_message stop_reason import_ recording_cancel leading_term transcribe_applies format_transcript_wraps fallback_paths reload_during toggle`
  gave 52 passed, 0 failed, 306 filtered out, exit 0.
- Probe outside the repository: the spelling pass before (`4d99381`) and after the fixes, taken from the
  source with `awk`, run side by side; the fallback formatter included directly from the worktree.
- Fuzz of the new spelling pass: 400,000 random texts (accents, CJK, ligature, combining mark, emoji,
  NBSP, zero-width space, BOM, curly quotes): 124,301 changed, no panic, letters, digits and line
  breaks preserved in every case.
- Removal check in a scratch copy, since deleted: each fix taken out in turn, then the tests run.
- Not exercised: a real microphone, the LLM.

## The listed findings

| # | Result | Where | What shows it |
|---|---|---|---|
| 1 | addressed | `src/dictionary.rs:117-121`, `:126`, `:186` | Probe: "it's" + `ITS`, "I'd" + `ID`, "we're"/"she'll" + `WERE`/`Shell`, "Robert's" + `Roberts`, "us" + `U.S.`, "am"/"pm" + `a.m.`/`p.m.` were all rewritten before and are all left alone now. The new guard brought regressions 13 and 14. |
| 2 | addressed as decided (text only) | `src/ui/tabs/dictionary.rs:25-28`, `README.md:340` | Both now say that ordinary words spelling a term when joined are replaced, with the "work day" example. |
| 3 | **not addressed** | `src/format/fallback.rs:59-64` | Fixed for one-word terms only. See below. |
| 4 | addressed | `src/format/prompt.rs:96-102` | Tags are removed only when the reply has both. `strip_transcript_tags_keeps_a_dictated_tag` covers all the replies the finding listed. |
| 6 | addressed | `src/audio/capture.rs:81-92`, `src/audio/vad.rs:46-52`, `src/app.rs:47-53`, `:75-81` | No audio, or all zeros, gives no noise floor, a capped threshold, and a "No audio from the microphone" log line and notification instead of the loud-room one. |
| 7 | addressed | `src/dictionary.rs:199` | `import_ignores_a_leading_byte_order_mark`: comment first line and term first line. |
| 8 | addressed (cancel path accepted as untested) | `src/app.rs` tests, `src/dictionary.rs` tests | Removal check: without the spelling-pass call, `transcribe_applies_the_word_list` fails; without the wrapping, or without the unwrapping, `format_transcript_wraps_the_request_and_unwraps_the_reply` fails. Non-ASCII and large-input tests exist and pass. |
| 9 | addressed | `src/app.rs:62-71`, `:278-292` | A reload during a recording now sets min(current, new maximum). Removal check: without the `min`, `reload_during_a_recording_limits_the_threshold_to_the_new_maximum` fails. The test covers the helper; its call from the reload arm was read. |
| 10 | addressed for the reported case | `src/dictionary.rs:126`, `:186` | Probe: "tail,scale" and "tail.Scale" + `Tailscale` stay as they are. The same change opened a different crossing, finding 13. |

### 3. MINOR, not addressed: a multi-word term at the start of a dictation is still capitalised

- `src/format/fallback.rs:59-64`; scope: module
- **Defect.** `starts_with_term` compares only the first word of the text with whole terms, so a term of
  two or more words never matches.
- **Scenario.** Raw mode, or the LLM is down, with `gRPC gateway` in the list. Dictate "grpc gateway is
  down". The spelling pass gives "gRPC gateway is down"; the output is "GRPC gateway is down."
- **Evidence** (probe, spelling pass then fallback):

  ```
  "grpc gateway is down" + ["gRPC gateway"] -> pass "gRPC gateway is down" -> raw "GRPC gateway is down."
  "I phone pro is here" + ["iPhone Pro"] -> pass "iPhone Pro is here" -> raw "IPhone Pro is here."
  "ddev's config broke" + ["ddev"] -> pass "ddev's config broke" -> raw "Ddev's config broke."
  "D dev restart" + ["ddev"] -> pass "ddev restart" -> raw "ddev restart."
  ```
- **Direction.** Test whether the text starts with a term followed by the end of the text or a character
  that is not a letter, digit or hyphen. That covers multi-word terms and possessives, and keeps
  "ddevs" and "ddev-like" capitalised as the current test wants.

## New breakage in the fix diff

### 13. MINOR: a match crosses the end of a sentence when the term contains a full stop

- `src/dictionary.rs:186-190` (`drops_punctuation`), used at `:126`; scope: module
- **Defect.** The fix removed the check that a run never crosses a sentence or clause mark. Its
  replacement only asks whether the mark occurs anywhere in the term, so for `Next.js`, `Node.js` or
  `Three.js` a sentence-ending full stop no longer stops the run. The plan requires that "a run never
  crosses a sentence or clause mark".
- **Scenario.** With `Next.js` in the list, dictate "Decide what comes next. JS frameworks change
  fast." The output is "Decide what comes Next.js frameworks change fast.": two sentences become
  one, and an ordinary word becomes a product name.
- **Evidence** (probe):

  ```
  "Decide what comes next. JS frameworks change fast." + ["Next.js"]
     old "Decide what comes next. JS frameworks change fast."
     new "Decide what comes Next.js frameworks change fast."
  "Restart the node. JS errors are gone." + ["Node.js"]
     old unchanged; new "Restart the Node.js errors are gone."
  ```

  `apply_terms_does_not_cross_clause_marks` still passes because its only term, `Tailscale`, has no mark.
- **Direction.** Block a clause mark followed by a space in the heard text unless the term also has that
  mark followed by a space. "st. Mary" for `St. Mary` keeps working.

### 14. MINOR: an ordinary hyphenated word that differs from a term only in capitals is rewritten

- `src/dictionary.rs:117-121` (`is_plain_word`); scope: module
- **Defect.** The old guard left alone any single word differing only in case, unless it had a capital
  after its first letter. The new one exempts every word with a hyphen, so hyphenated words lost that
  protection. The plan requires such a word to be left alone, as does the brief's spelling invariant.
  The README now describes the new behaviour, so if it is wanted the plan has to change instead.
- **Scenario.** With `X-Ray` (the AWS tool) in the list, "the patient's x-ray is ready" becomes "the
  patient's X-Ray is ready". With a lowercase `follow-up`, a sentence starting "Follow-up questions"
  loses its capital, and the fallback formatter then keeps it lowercase.
- **Evidence** (probe; the old code left all four unchanged):

  ```
  "the patient's x-ray is ready" + ["X-Ray"] -> "the patient's X-Ray is ready"
  "please follow-up on it" + ["Follow-Up"] -> "please Follow-Up on it"
  "Follow-up questions are welcome" + ["follow-up"] -> "follow-up questions are welcome"
  "Harness-dev is ready" + ["harness-dev"] -> "harness-dev is ready"
  ```
- **Direction.** Leave a hyphenated word alone when it equals the term apart from case and has no capital
  after its first letter, and pin it with a test. "harness-dev" for `HarnessDev` differs by more than
  case, so it still matches.

## The invariants after the fixes

1. **The automatic threshold never exceeds the maximum: holds.** It is written at three places
   (`src/app.rs:193`, `:268`, `:292`). Every automatic value comes from `Calibration::new`, which ends in
   `min(max)`, or from `unmeasured_threshold`, which limits the current value to the new maximum.
2. **Every way a recording ends leaves the capture stopped and recalibration available: holds, by
   reading.** The fix diff does not touch the lifecycle, and the merge kept both sides: the handle is
   taken at `src/app.rs:408` (hotkey, silence, maximum length) and `:455` (cancel), and
   `RecordingHandle::stop` clears the recording flag before anything that can fail.
3. **Spelling pass: byte-safe, and no letters lost (fuzz above). "Never changes ordinary words" does not
   hold**: findings 13 and 14.
4. **No dictated text is lost before output: holds** for the fixed code. A lone dictated tag now survives.

**`toggle --no-enter` holds, by reading.** The flag is set only by a toggle press handled while the state
is Idle (`src/app.rs:233-238`), and every start of a recording is such a press, so each dictation
overwrites the previous value. After a cancel, a failed start or a too-short recording the state is
Idle, so the next press resets it and nothing leaks. It is read at `:515` for all stop reasons. The
clipboard routes never press Enter. The tray and evdev hotkeys send `false`, and an IPC message from
an older client without the field reads as `false`. No test drives this in the daemon loop.

## Set aside

1. "harnessdev", "nodejs" and "Nodejs" are no longer corrected to `harness-dev` and `Node.js`; they were
   before. Out of scope: a stated choice, in the README and pinned by a test, that follows from
   protecting "am" and "us". The plan's requirement still says punctuation is ignored in one-word
   runs. Owner: confirm the trade and update that row; it also names `ends_clause`, now removed.
2. A name heard with a curly apostrophe ("O’BRIEN") no longer matches a term typed with a straight one.
   Out of scope: speech engines normally write the straight one; not seen in real output.
3. A reply that itself starts with a dictated opening tag and ends with a dictated closing tag still
   loses both. Out of scope: it cannot be told apart from an echo.
4. An LLM that echoes only the closing tag now has it typed into the document. Out of scope: the plan
   records no such reply, and the choice protects dictated tags.
5. A headset that sends exact zeros in a quiet room would be reported as "No audio from the microphone".
   Out of scope: needs such a device to confirm, and the threshold stays usable.
6. A reload from manual to automatic during a recording limits the threshold but does not measure the
   room afterwards, so a very low manual value stays until the next recalibration. Out of scope: the
   finding was about the maximum, which holds.
7. Findings 5, 11 and 12: declined, not re-examined. The full suite was not re-run, per the brief.
