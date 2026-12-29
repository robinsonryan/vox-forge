# Silence calibration fix + word list

Tier: LIGHT (two small related changes in one crate).

Why: on little-lenovo, recordings end while the speaker is still talking. On 2026-12-09
a recalibration set the threshold to -34.4 dB and the next recording ended after 4.5 s.
Replaying speech at that recording's level gives a 3.35 s false "silence" at -34 dB.
Calibration claims a 2 s sample but reads only the 500 ms pre-roll buffer, and nothing
caps the result.

## Reuse

- Threshold sharing (`SharedThreshold`), the always-on capture stream, `AudioConfig`, `notify`.
- Word list: the existing `dictionary.custom_terms` (CLI, settings tab, LLM prompt) is the
  one list. No second list.

## Ledger: calibration

| ID | Requirement | Implementation | Tests | Status |
|---|---|---|---|---|
| C1 | Calibration measures the full requested duration (2 s), not the pre-roll buffer; pre-roll still fills meanwhile | `CaptureState::{begin_calibration, push_idle, end_calibration}`, `AudioCapture::calibrate_noise_floor` in `src/audio/capture.rs` | `calibration_collects_full_duration_while_pre_roll_keeps_filling`, `calibration_is_bounded_and_off_after_it_ends` | done |
| C2 | Noise floor uses a low percentile (20th) of 50 ms windows so keypresses or a few words do not raise it | `noise_floor_db` in `src/audio/capture.rs` | `noise_floor_ignores_loud_bursts`, `noise_floor_needs_audio` | done |
| C3 | Calibrated threshold = min(noise floor + margin, `audio.silence_threshold_max_db`), new config key, default -48.0; manual threshold is not capped | `Calibration::new` in `src/audio/vad.rs`; `AudioConfig::silence_threshold_max_db` | `quiet_room_threshold_is_not_capped`, `loud_room_threshold_is_capped`, `threshold_exactly_at_the_maximum_is_not_reported_as_capped`; manual path by reading | done |
| C4 | One helper computes it for startup, recalibrate and config reload | `calibrate` in `src/app.rs`, called from all three places | by reading (needs a microphone) | done |
| C5 | When the cap applies, log a warning and, on recalibrate, say in the notification that the room is loud and auto-stop may need the hotkey | `calibrate` (warning), `recalibrated_message` (notification) in `src/app.rs` | `recalibrated_message_mentions_loud_room_only_when_capped`; log line by reading | done |
| C6 | Every recording stop logs its reason (hotkey, silence, max length) with elapsed time, threshold, current level and silence length | `stop_reason` and the log line in `App::run_daemon`, `src/app.rs`; cancel is logged too | `stop_reason_names_only_events_that_end_a_recording`; log line by reading | done |
| C7 | Calibration does not block the async runtime (no `std::thread::sleep` in async context) | `calibrate_noise_floor` is async and uses `tokio::time::sleep` | by reading (needs a microphone) | done |
| C8 | Old config files without the new key still load; README documents the key | serde default in `src/config.rs`; `[audio]` example in `README.md` | `audio_config_without_threshold_max_loads_default` | done |
| N1 | Non-goal: replacing volume detection with a speech-detection model | — | — | excluded |

## Ledger: word list

Measured 2026-12-29 on 12 synthetic clips (27 checked names/phrases) and six real misses:

| Setup | Correct of 27 |
|---|---|
| Laptop engine (v3), raw | 20 |
| Server engine (v2 + word list), raw | 24 |
| v3 + list, old cleanup prompts | 23-24, and it answered or dropped some dictations |
| v3 + list + spelling pass + new prompts | 25 |
| Server engine + the same | 25-26 |

| ID | Requirement | Implementation | Tests | Status |
|---|---|---|---|---|
| W1 | One list, `dictionary.custom_terms`, drives everything | `App::transcribe` (spelling pass) and `App::format_transcript` (prompt) both read `config.dictionary.custom_terms`; CLI and settings tab edit it | `build_system_prompt_includes_custom_terms`; `app.rs` wiring by reading | done |
| W2 | Spelling pass after every STT provider: runs of 1-4 words that equal a term ignoring case, spaces and hyphens become the term (other punctuation must be in the term too) ("CC stake" -> "CCStake", "D dev" -> "ddev"), so it also works when the LLM times out or mode is raw | `dictionary::apply_terms`, called in `App::transcribe` on every provider's result, before the state machine, LLM, fallback and correction log | `apply_terms_joins_split_words`, `_prefers_the_longest_run`, `_changes_words_that_differ_in_punctuation`, `_without_usable_terms_returns_text`; `app.rs` wiring by reading | done |
| W3 | Spelling pass leaves a single ordinary word alone: a one-word match differing only in case is changed only if the heard word has a capital after its first letter ("SIFT"/"TailScale" yes; "sift"/"Helm" no). Deviation after review: a plain word that differs only by punctuation is also left alone ("am" is not "a.m."), so "harnessdev" and "nodejs" are not corrected | `dictionary::match_run`; punctuation at the edge of a term (`C#`, `.NET`) does not count as a spelling difference | `apply_terms_leaves_ordinary_words_alone`, `_fixes_odd_capitals_in_one_word`, `_does_not_double_a_terms_own_punctuation` | done |
| W4 | Punctuation around a match is kept; a run never crosses a sentence or clause mark | `dictionary::match_run`, `drops_punctuation`; a run does not cross a line break either | `apply_terms_keeps_surrounding_punctuation`, `_does_not_cross_clause_marks`, `_preserves_other_whitespace` | done |
| W5 | Prompts: never answer or act on the dictation, keep every sentence, treat the list as names likely misheard; code mode carries the full standard rules | `prompts/*.txt` | `every_llm_template_has_terms_and_never_answers`, `code_template_carries_the_standard_rules` | done |
| W6 | The transcript is sent to the LLM inside `<transcript>` tags, for every LLM provider | `prompt::wrap_transcript` at the one `llm.format` call in `App::format_transcript`; `prompt::strip_transcript_tags` on the reply | `wrap_transcript_adds_tags`, `strip_transcript_tags_removes_echoed_tags`; `app.rs` wiring by reading | done |
| W7 | Config reload picks up list changes without a restart | No change needed: the `ReloadConfig` arm in `App::run` replaces `self.config`, and both uses read the list from it on each dictation | checked by reading | done |
| W8 | `dictionary import <file>` accepts the speech server's `words.txt` (`#` comments skipped) from the CLI | `dict import <file>` (`dictionary` is an alias): `DictAction::Import`, `handle_dict_action`, `dictionary::import_from_file`; a `#` inside a word (`C#`) is not a comment | `dict_import_takes_a_file`, `import_skips_comments`; run against the server's `words.txt` | done |
| W9 | README documents the word list | README, "Dictionary" | — | done |
| N2 | Non-goal: switching the engine to sherpa-onnx for in-engine word boosting (at most one more correct of 27, for a second engine and a 660 MB model) | — | — | excluded |

## Decisions

- Cap -48 dB: replaying speech scaled to the logged recording peaks (-15 to -35 dB), the
  longest false silence at -48 is 1.85 s (quietest) against a 3 s timeout; at -45 it is 4.35 s.
  Cost: a room louder than the cap never auto-stops; the hotkey still ends the recording.

## After review and audit (2026-12-29)

Added beyond the ledger, each from a review finding or a bug met on the way:
- Cancel stops the capture and discards the audio (no automated test: needs a microphone).
- A reload during a recording limits the current threshold to the maximum (`unmeasured_threshold`).
- All-zero audio is not ambient noise; a silent microphone is reported as such, threshold -48.
- Fallback formatting keeps a leading term's own spelling; import strips a byte-order mark;
  the log shows `[dictionary]` when the spelling pass changed something.
- The code prompt carries the standard rules, treats text as a command only when a command was
  dictated, and keeps statements that lead up to a request.

Deviations accepted:
- A run may cross a mark the term itself has before a space ("st. Mary"), and a spaced hyphen
  ("tail - scale"), which speech engines rarely write.
- A plain word with a hyphen the term lacks is still changed ("tail-scale" -> "Tailscale").
- `app.rs` wiring for the word list is covered by stub-provider tests; the reload arm, stop log
  and calibration timing are checked by reading only.
- The prompt comparison ran from throwaway scripts; only its results are recorded here.

Installed on little-lenovo 2026-12-29 11:24 MST: floor -55.7 dB, threshold -48.0 dB (capped).
