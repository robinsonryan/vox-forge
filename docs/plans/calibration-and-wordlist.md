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
| C1 | Calibration measures the full requested duration (2 s), not the pre-roll buffer; pre-roll still fills meanwhile | | | open |
| C2 | Noise floor uses a low percentile (20th) of 50 ms windows so keypresses or a few words do not raise it | | | open |
| C3 | Calibrated threshold = min(noise floor + margin, `audio.silence_threshold_max_db`), new config key, default -48.0; manual threshold is not capped | | | open |
| C4 | One helper computes it for startup, recalibrate and config reload | | | open |
| C5 | When the cap applies, log a warning and, on recalibrate, say in the notification that the room is loud and auto-stop may need the hotkey | | | open |
| C6 | Every recording stop logs its reason (hotkey, silence, max length) with elapsed time, threshold, current level and silence length | | | open |
| C7 | Calibration does not block the async runtime (no `std::thread::sleep` in async context) | | | open |
| C8 | Old config files without the new key still load; README documents the key | | | open |
| N1 | Non-goal: replacing volume detection with a speech-detection model | — | — | excluded |

## Ledger: word list

Filled in after the experiment (which stage can apply the list, measured on real misses).

## Decisions

- Cap -48 dB: replaying speech scaled to the logged recording peaks (-15 to -35 dB), the
  longest false silence at -48 is 1.85 s (quietest) against a 3 s timeout; at -45 it is 4.35 s.
  Cost: a room louder than the cap never auto-stops; the hotkey still ends the recording.
