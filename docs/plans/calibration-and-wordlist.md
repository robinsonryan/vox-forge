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

Filled in after the experiment (which stage can apply the list, measured on real misses).

## Decisions

- Cap -48 dB: replaying speech scaled to the logged recording peaks (-15 to -35 dB), the
  longest false silence at -48 is 1.85 s (quietest) against a 3 s timeout; at -45 it is 4.35 s.
  Cost: a room louder than the cap never auto-stops; the hotkey still ends the recording.
