# Codex second review — dictation

**Verdict:** 6 findings; worst severity: blocker.

**Invariant:** does not hold — Reviewed git diff 94af0b5..HEAD -- src prompts README.md and traced callers with rg and numbered source reads. Both worktrees point to 42e130a96611cdf411568b4691dbdff6efe163ea. Startup and explicit recalibration use the capped helper, but active-recording reload can retain a threshold above the new maximum. Hotkey, silence, maximum duration and cancellation take and stop the recording handle; stream errors only log. Other Notify producers occur after capture has stopped. Spelling offsets preserve UTF-8 boundaries, but clause punctuation can be removed. Reply cleanup can delete dictated tags. Findings are substantiated by source inspection, not runtime reproduction.

| id | severity | file:line | summary | scope | dimension | verified by run |
|---|---|---|---|---|---|---|
| c1 | blocker | src/app.rs:240 | Reloading during recording can leave the threshold above the configured cap indefinitely. | module | 1 | no |
| c2 | blocker | src/format/prompt.rs:98 | Tag stripping deletes literal tags belonging to the dictated text. | module | 1 | no |
| c3 | major | src/dictionary.rs:111 | Spelling matches can cross clause punctuation inside a whitespace-delimited word. | module | 1 | no |
| c4 | major | src/app.rs:494 | Fallback formatting undoes dictionary spelling in raw mode and on LLM failure. | cross-module | 1 | no |
| c5 | major | src/audio/capture.rs:158 | Audio-stream errors leave the active recording and recalibration guard in place. | module | 1 | no |
| c6 | minor | src/cli.rs:299 | The new import command lacks the required boundary and concurrent-input tests. | module | 5 | no |

## c1 — Reloading during recording can leave the threshold above the configured cap indefinitely.

**Failure scenario:** Start with manual threshold -30 dB, begin recording, then reload configuration enabling automatic calibration with maximum -48 dB. Because recording is Some, calibration is skipped, but the new configuration is accepted. The threshold remains -30 dB for this and subsequent recordings, allowing quiet speech to trigger auto-stop.

**Evidence:** src/app.rs:238-245 updates the automatic threshold only when recording.is_none(); line 272 installs new_config regardless. The recording-start path at lines 345-363 does not perform deferred calibration or enforce the cap.

**Direction:** Immediately enforce the new cap when automatic mode is enabled, and defer any required measurement until capture is idle.

## c2 — Tag stripping deletes literal tags belonging to the dictated text.

**Failure scenario:** A correctly formatted reply saying 'Close with </transcript>' becomes 'Close with'. A reply consisting of the literal '<transcript>' becomes empty. Neither reply needs to contain an echoed wrapper.

**Evidence:** strip_transcript_tags independently removes a prefix and suffix without checking their provenance. src/app.rs:550-552 sends the stripped result onward. The test at src/format/prompt.rs:249 explicitly expects removal of an unmatched closing tag.

**Direction:** Use framing that distinguishes wrapper metadata from dictated content, including literal tag mentions; do not infer wrapper ownership solely from matching text at the edges.

## c3 — Spelling matches can cross clause punctuation inside a whitespace-delimited word.

**Failure scenario:** With 'Tailscale' configured, 'tail,scale' becomes 'Tailscale', deleting the comma and merging separate items. Similarly, 'tail.Scale' is rewritten across its period.

**Evidence:** word_ranges splits only on whitespace. match_run checks clause endings only in before_last, which is empty for a one-word run. normalise then removes internal commas and periods, allowing the entire span to match.

**Direction:** Check clause boundaries throughout the candidate span before normalization, while retaining the intended handling of punctuation within legitimate names.

## c4 — Fallback formatting undoes dictionary spelling in raw mode and on LLM failure.

**Failure scenario:** With 'ddev' configured, transcription 'D dev quality' becomes 'ddev quality' in the spelling pass, then 'Ddev quality.' in raw mode or after an LLM timeout. The final output no longer preserves the configured tool name.

**Evidence:** src/app.rs:494 applies terms before formatting. Lines 523, 557 and 565 subsequently call format_fallback. src/format/fallback.rs:33 and 64 unconditionally uppercase the first character.

**Direction:** Preserve recognized dictionary spellings through fallback cleanup and test the final output for raw, failed-provider and timeout paths.

## c5 — Audio-stream errors leave the active recording and recalibration guard in place.

**Failure scenario:** The microphone disconnects during recording after a speech-containing buffer. The callback reports an error but capture remains marked active. VAD repeatedly sees the unchanged buffer, while recalibration is rejected until the hotkey or maximum duration stops recording.

**Evidence:** The stream-error callback at src/audio/capture.rs:158-160 only logs. It does not notify the daemon or clear capture state. src/app.rs:220-222 rejects recalibration whenever recording is Some; recording cleanup occurs only in the stop and Notify arms.

**Direction:** Propagate capture errors to the daemon, stop and clear the active recording, and provide an explicit recovery path for the failed stream.

## c6 — The new import command lacks the required boundary and concurrent-input tests.

**Failure scenario:** An empty file, a very large file, invalid UTF-8, simultaneous imports, or a permission-denied file reaches the new command without a test establishing its outcome or preservation of existing configuration.

**Evidence:** The CLI test covers only parsing a normal filename. Inspection of src/dictionary.rs:322-384 found round-trip, mixed blank-line/duplicate, nonexistent-file and comment tests, but none of these input classes. No test exercises the import-and-save command path in src/main.rs:463-466.

**Direction:** Add behavioral coverage for those reachable classes, asserting persisted results and unchanged configuration after failures; exercise simultaneous imports against the same configuration.
