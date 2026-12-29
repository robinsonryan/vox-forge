# Re-review, round 1: module "voice" (spoken slash commands and "slash paste")

Reviewed: `git diff fac4fbd..b90c71b -- src README.md`, against findings 1-8 in `voice.findings.json`.
Verdict: **8 addressed, 0 not addressed, 0 new.**

## How it was checked

Nothing in the worktree was edited or built. Commit `b90c71b` was unpacked into
`/tmp/claude-1000/s/134541153340/scratchpad/rereview-voice/src-tree` with its own build folder.
Logs are in `…/rereview-voice/logs`, the probe tests and the mutation script in `…/rereview-voice/tools`.

| Run | Result | Log |
|---|---|---|
| Full suite on `b90c71b` | 407 passed, 0 failed, 1 ignored | `20261229T193938Z-cargo-test.log` |
| `cargo clippy --all-targets -- -D warnings`, `cargo fmt --check` | clean | `20261229T194101Z-cargo-clippy.log` |
| Probes of the parser (below) | passed | `20261229T193852Z-cargo-test.log` |
| Mutation set A: eight edits undoing seven guards | 8 tests fail, at least one per guard | `20261229T194005Z-cargo-test.log` |
| Mutation set B: four more guards undone | 6 tests fail, at least one per guard | `20261229T194153Z-cargo-test.log` |
| New ssh tests, 25 runs idle and 25 on one core shared with three busy loops | 0 failures | binary run directly |

`20261229T194046Z-cargo-test.log` is void: cargo reused the binary of set A. Set B was rebuilt and run again.

## The findings

**1 — addressed.** `src/voice_commands/mod.rs`, `Spoken::line`: every dictation with a command or a
paste is put on one line; ordinary text returns early, unchanged. Probe: CR, LF, tab, vertical tab,
form feed, U+0085, U+2028 and U+2029 around a marker all become spaces. Through the whole pipeline,
with `skip_enter`: `line_breaks_are_typed_only_in_ordinary_dictation` (`src/app.rs`). Keeping the
line breaks again (set A) fails that test and `a_command_or_a_paste_has_no_line_breaks`.

**2 — addressed.** `src/voice_commands/mod.rs:149-150`: "splash" counts only when an exact name is the
whole rest of the dictation and is not one of the four protected names; "flash" never counts. Probe:
"Flash memory is cheaper than it used to be.", "Flash exit signs are required by code.", "Splash
clear water on it.", "Flash quit working after the update.", "Splash log out of the site first.",
"Splash ex it", "Splash log-out", "Um, splash clear." → all ordinary text. Undoing either condition
(sets A and B) fails `splash_counts_only_when_the_whole_dictation_is_a_command`.

**3 — addressed.** `src/voice_commands/mod.rs:124`, `after_fillers`. Probe: "Um, slash compact." and
"Uh, um, slash compact." → `/compact`, clear. "Um, we should look, slash paste, what does it mean?"
keeps its "Um". "Okay, slash clear." stays ordinary text ("okay" is a word, not a filler). An empty
filler list (set B) fails `fillers_before_slash_are_skipped`.

**4 — addressed.** `src/voice_commands/mod.rs:45` (guess from 75 %) and `:253-256` (a protected name
that close means no guess at all). Probe: "Slash rename this session" → `/rename this session`;
"Slash hello there" → `/hello there`; "Slash moral support" → `/moral support`; "Slash logs out" →
`/logs out`; "Slash logged out" → `/logged out`; all without Enter. Removing the protected rule
(set A) fails `exact_only_commands_have_no_near_misses`. What is left: a four-letter word one letter
away from a name is still replaced, without Enter ("look" is 75 % like "loop", "cast" 75 % like
"cost"). That is a far narrower case than the finding and the notice names what was typed.

**5 — addressed.** `src/app.rs:113` (`paste_shortcut`): an unusable setting is reported at start and on
reload and `ctrl+shift+v` is used, so the dictation is delivered. `src/app.rs:126`
(`undelivered_message`): after a failed step the notification says where the text is, or that it could
not be saved. The command it names exists (`src/main.rs`, `CorrectionAction::List`, last 10 entries,
full text). Silencing the notification (set A) fails `a_failed_delivery_says_where_the_text_is`.

**6 — addressed.** `src/hotkey/mod.rs`, `Modifier::from_name` is the one list of modifier words, used by
`parse_hotkey` and `Shortcut::parse`; `meta+v` and `cmd+v` are accepted by both
(`both_shortcut_settings_accept_the_same_modifier_words`). The two still split the string and map the
key separately (`insert` is only a paste key, F-keys only a hotkey); they produce different key types,
so this is not held against the fix.

**7 — addressed.** `src/voice_commands/list.rs:211`: `tokio::fs::write(...).await`. `grep -n
"std::fs::write" src/voice_commands/list.rs` → only line 404, in a test.

**8 — addressed.** The tests run `fetch_names` with a shell script in place of ssh, and
`perform_steps` (`src/output/typing.rs:120`) with a failing step at every position. Each guard was
removed and a test failed:

| Guard removed | Failing test |
|---|---|
| time limit (made 1000 times longer) | `a_slow_host_is_given_up_and_its_ssh_is_ended` |
| kill when given up | `a_slow_host_is_given_up_and_its_ssh_is_ended` |
| size limit | `an_oversized_listing_is_refused` |
| exit code rule | `the_host_is_asked_and_its_answer_checked`, `remote_listing_is_validated` |
| stop at the first failed step | `a_failed_step_ends_the_delivery_without_enter` |

## The invariants, after the fixes

1. **Enter only on a clear match and after every step succeeded — holds.** `perform_steps` stops at the
   first error and Enter is the last step. An unclear command or a paste left out still sets
   `allow_enter` to false (`delivery`, unchanged). No typed text of a command or paste has a line break.
2. **Protected names only on an exact match — holds.** Probe: every insertion, deletion and replacement
   of one letter in clear, exit, quit, logout and "log out", after slash, splash and flash, with and
   without a filler, with four endings (37,560 transcripts). A protected name came out only after a real
   "slash" and only when the letters that follow spell it.
3. **Ordinary dictation unchanged — holds.** Probe: 57,122 transcripts built from fillers, slash, splash,
   flash, paste, names, plain words and line breaks. Whatever is ordinary comes back byte for byte.
4. **Clipboard never typed, sent, logged or stored — holds.** The fix diff adds no clipboard read or
   write (grep for `get_text`, `wl-paste`, `paste_text`, `set_text` in the added lines → nothing). The new
   notification carries an error text and a pointer, not the dictation.
5. **No words lost — holds.** In the same 57,122 transcripts the only words the parser leaves out are
   "um" and "uh". After a failed delivery the text is in the corrections file and the user is told.

## Set aside

- "Slash cost by half" runs the command, "slash paste" anywhere pastes, line breaks become spaces, "Slash stats" types `/status` — out of scope: accepted in the brief.
- "Um, slash the price" is now a command dictation (`/the price`, no Enter, notice) — out of scope: follows from the accepted rule that "slash" first is a command.
- "Slash clear cash" with a skill named `clear-cache` runs `/clear cash` with Enter — out of scope: read from the exact matching, which this diff did not change; "clear" is heard exactly there.
- "Slash, um, details" types `/details` without Enter, because the filler is joined to the name — out of scope: not changed by this diff, and Enter is not pressed.
- "Umm" and "uh huh" before "slash" are not skipped — out of scope: the ledger names "um" and "uh".
- The notification that says where the text is asks to close after 3 seconds, like all others — out of scope: existing behaviour of `src/notify.rs`; the README says the same thing.
- If only the final Enter fails, the notification says "not fully typed" although the text is there — not judged a defect: no Enter was pressed and nothing is lost.
- An unusable `paste_shortcut` is also reported when `voice_commands.enabled` is false — not judged a defect: the setting is wrong either way.
- The start-up report of an unusable shortcut is tested only through the reload path — not judged a defect: both call the same function (`App::new`, `apply_config`).
- Real key presses, a real ssh host and real voice — out of scope: not available here; the plan keeps them open.
- `src/config.rs`, `src/providers/registry.rs` and commit `bff1e0d` — belongs to the orchestrator, as the brief says; not read.
