# Spoken slash commands and "slash paste"

Tier: LIGHT. Approved by Ryan 2026-12-29. Starts from feature/dictation-integration.

Load-bearing invariant: Enter is pressed after a slash command only when the match is clear,
and clipboard contents never reach the LLM, the log or the corrections file.

## Ledger

| ID | Requirement | Implementation | Tests | Status |
|---|---|---|---|---|
| S1 | A dictation whose first word is "slash", after any "um" or "uh", is matched against the known command names, longest run of words first (up to 4), ignoring case, spaces, hyphens and punctuation: "Slash Wait, what?" -> `/wait-what`; "Slash code review high." -> `/code-review high` | `voice_commands/mod.rs` `parse`, `after_fillers`, `exact_match` | `recorded_clips_become_their_commands`, `longest_name_wins`, `fillers_before_slash_are_skipped` | done |
| S2 | Clear near-misses match too: a sound-alike table for letter names ("Q"/"cue" -> queue) and a high-similarity spelling match that has no close runner-up. `clear`, `exit`, `quit`, `logout` match exactly or not at all: words close to one of them are typed as heard, never as another command | `voice_commands/mod.rs` `near_match`, `SOUND_ALIKES`, `EXACT_ONLY` (at least 85% alike and 10 points ahead of the next name) | `sound_alikes_and_close_spellings_are_clear`, `a_close_runner_up_makes_the_match_unclear`, `exact_only_commands_have_no_near_misses` | done |
| S3 | "splash" counts as "slash" only when the whole dictation is "splash" and an exact command name, or "splash paste" ("Splash details." -> `/details`; "Splash details high" is text), and never for `clear`, `exit`, `quit`, `logout`. "flash" is always text | `voice_commands/mod.rs` `parse_from_slash`, `mark_pastes`, `MISHEARD_SLASH` | `splash_counts_only_when_the_whole_dictation_is_a_command`, `slash_paste_becomes_a_marker_anywhere` | done |
| S4 | The command name is never sent to the LLM. Words after it: up to three are kept as heard, without the sentence capital and final full stop ("high", "file"); longer text goes through the normal cleanup | `voice_commands/mod.rs` `text_as_heard`, `line`; `app.rs` `format_spoken` | `short_arguments_are_kept_as_heard`, `the_command_name_is_never_sent_to_the_llm`, `a_command_or_a_paste_has_no_line_breaks` | done |
| S5 | "slash" first but no clear match: type "/" + the closest name, or the first word heard when nothing is close, then the rest; do NOT press Enter; notify that the command was not recognised | `voice_commands/mod.rs` `near_match` (guess from 75% alike, none near an exact-only name), `as_heard`; `app.rs` `delivery`. "Slash" alone types `/` | `unknown_command_is_guessed_or_kept_but_never_clear`, `an_unclear_command_is_typed_without_enter` | done |
| S6 | "slash" anywhere else is ordinary text ("We need to slash the price"), except "slash paste" (S9) and, since the follow-up, an exact command name (F3) | `voice_commands/mod.rs` `parse` | `slash_inside_a_sentence_is_ordinary_text` | replaced by F3 for exact names |
| S7 | Command names: Claude Code built-ins (constant list) + names in local `~/.claude/skills/*/SKILL.md` and `~/.claude/commands/*.md` + the same two folders on `voice_commands.source_host` over ssh (config, empty = off), non-interactive with a short timeout | `voice_commands/list.rs` `BUILT_IN`, `local_names`, `fetch_names`, `names_from_listing` | `local_skills_and_commands_join_the_built_in_names`, `remote_listing_is_validated`, `ssh_never_prompts_and_never_takes_the_host_as_an_option`; with a stand-in for ssh: `the_host_is_asked_and_its_answer_checked`, `a_slow_host_is_given_up_and_its_ssh_is_ended`, `an_oversized_listing_is_refused`. Real ssh was not run | built; live ssh check open |
| S8 | The list refreshes in the background at start, hourly and on config reload; the last good list is cached in the data dir, so an unreachable host keeps the old one; a refresh never delays a dictation or the start of the daemon | `voice_commands/list.rs` `CommandList::spawn`, `store_names`; `app.rs` config reload | `a_failed_refresh_keeps_the_old_list_and_a_reload_updates_it`, `a_good_listing_is_published_and_kept`, `the_last_good_remote_list_is_used_for_its_own_host_only`. The hourly timer has no test | done |
| S9 | "slash paste" anywhere in a dictation puts the clipboard at that spot: text before it is typed, the paste shortcut is pressed, text after it is typed; several per dictation work. Line breaks in that text become a space, in every mode | `voice_commands/mod.rs` `mark_pastes`, `segments`, `Spoken::line`; `output/typing.rs` `output_segments` | `slash_paste_becomes_a_marker_anywhere`, `segments_follow_the_spoken_order`, `line_breaks_are_typed_only_in_ordinary_dictation`, `dictations_are_delivered_and_logged_with_the_marker` | built; live desktop check open |
| S10 | Vox Forge never reads the clipboard text: it presses the app's paste shortcut, `voice_commands.paste_shortcut`, default `ctrl+shift+v` (terminals and most apps). This also keeps multi-line text from pressing Enter. An unusable setting is reported at start or reload and the default is used | `output/clipboard.rs` `Shortcut` (modifier words shared with the hotkey: `hotkey/mod.rs` `Modifier`); `app.rs` `paste_shortcut`; pressed as in F1. Exception: the X11 text check in `has_text` fetches the text and drops it | `shortcut_becomes_key_events`, `unusable_shortcuts_are_refused`, `both_shortcut_settings_accept_the_same_modifier_words`, `an_unusable_paste_shortcut_is_reported_on_reload_and_replaced`. Real key press untested | built; live desktop check open |
| S11 | The spot survives cleanup: a marker stands in for it in the LLM text; if the reply does not hold exactly the same number of markers, use the local fallback cleanup instead. The marker is never typed, logged as text only | `PASTE_MARKER`; `format/prompt.rs` `with_paste_rule` (added to the system prompt only when the text has a marker); marker count check in `app.rs` `format_transcript`; text of markers alone skips the LLM | `paste_rule_is_added_only_for_a_marker`, `text_of_markers_alone_never_reaches_the_llm`, `a_lost_marker_uses_the_local_cleanup`, `dictations_are_delivered_and_logged_with_the_marker` | done |
| S12 | Empty clipboard or no text type on it (checked by type, not content): leave the spot out, notify, do not press Enter | `output/clipboard.rs` `has_text`; `voice_commands/mod.rs` `without_pastes`; `app.rs` `delivery` | `clipboard_text_is_recognised_by_type`, `leaving_out_pastes_joins_the_text`, `an_empty_clipboard_leaves_the_spot_out_without_enter` | built; live desktop check open |
| S13 | Enter (auto-enter, Escape window, `--no-enter`) happens once, at the very end. A step that fails ends the delivery without Enter, and a notification says that the text is in the corrections file | `output/typing.rs` `steps`, `perform_steps`, `auto_enter`; `app.rs` `undelivered_message` | `enter_comes_once_after_the_last_segment`, `a_failed_step_ends_the_delivery_without_enter`, `a_failed_delivery_says_where_the_text_is`, `no_enter_toggle_applies_to_commands` | done |
| S14 | Config `[voice_commands]`: `enabled` (default true), `source_host` (default empty), `paste_shortcut`; old configs load; README documents it; CLI `vox-forge commands` prints the known names and where each came from | `config.rs` `VoiceCommandsConfig`; `main.rs` `print_commands`; README | `config_without_voice_commands_loads_defaults`, `commands_lists_slash_commands` | done |
| S15 | The "room is loud" warning appears only when the capped threshold is less than 5 dB above the noise floor (today: floor -55.7, threshold -48 is fine) | `audio/vad.rs` `Calibration::room_is_loud` | `capped_threshold_is_loud_only_within_5_db_of_the_noise_floor` | done |
| N1 | Non-goal: spoken file paths (Ryan: leave for now) | — | — | excluded |
| N2 | Non-goal: plugin commands (`plugin:skill`) and per-project commands | — | — | excluded |

## Evidence

Engine v3 on 13 synthetic clips: "Slash talk." / "Slash Wait, what?" / "Splash details." /
"Slash compact." / "Slash code review high." / "Slash Q, add, Fix the login page." /
"Slash hand off." / "slash brainstorm how the calendar should work." / "Slash tail drop file." /
"Slash spec the new calendar feature." / "Slash loop five minutes, check the deploy." / decoys:
"We need to slash the price and talk to the vendor." / "The date or slash time field is wrong, so
check the details." Real voice untested. ssh from little-lenovo to harness-dev works without a
prompt from a bare environment.

Paste marker, measured against the live LLM: with the marker alone, about half of the replies lost
it. With the PASTED TEXT rule at the end of the system prompt, 72 of 72 replies kept the markers
and the words around them, across the four modes. Text of markers alone gets "I'm sorry, no content
was provided". Cleaning the text on each side separately adds stray full stops.

## Decisions

- Match in code, not in the LLM: the LLM turned a request into a shell command in tests.
- Press the paste shortcut instead of typing clipboard text: nothing private is handled and line
  breaks are safe. Ctrl+V does not paste in terminals.
- A comma or full stop right after "slash paste" is not typed: it belongs to the spoken command and
  would change a pasted path or link.
- Dictations with a command or a paste are always typed, also in `clipboard_apps`: that path sends
  Ctrl+V and replaces the clipboard that is about to be pasted.
- Line breaks in the text of a command or around a paste become spaces, because these dictations are
  typed and a typed line break is Enter. Ordinary dictation keeps its line breaks.

## After review and audit (2026-12-29)

- "flash" never counts, and "splash" only as the whole dictation: narrowed after review, because
  "Flash memory is cheaper" ran `/memory`. Told to Ryan the same day.
- Command names are limited to ASCII letters, digits, "-" and "_", 64 characters, 500 per source;
  the remote listing to 256 KB.
- The `hotkey` setting now also accepts `cmd` and `logo` for Super (shared word table).
- On X11 the empty-clipboard check fetches the text and drops it; on Wayland it reads types only.
- "que" also means queue; punctuation standing alone before "slash" is skipped.
- Tested at the level of the decision, not the wiring: sending the notification for an unknown
  command or empty clipboard, refresh on config reload, the output of `vox-forge commands`.
- Second reviewer (Codex) fell back: its usage check did not answer.

Installed on little-lenovo 2026-12-29 12:46 MST: 75 names loaded, those of harness-dev over real
ssh. Open: the paste key press in a real window, real voice, a large paste (fixed 100 ms wait).

## Follow-up: first real use (2026-12-29)

Ryan said "slash wait what slash talk slash paste" and got `/wait-what slash talk v`. He expected
`/wait-what /talk ` + the clipboard. The engine heard it correctly; `wtype` sent
`-M ctrl -M shift -k v`, but COSMIC delivered a bare "v": it ignores virtual-keyboard modifiers.

| ID | Requirement | Implementation | Tests | Status |
|---|---|---|---|---|
| F1 | On Linux the paste shortcut is pressed through a kernel virtual keyboard (`/dev/uinput`, evdev crate), created once at daemon start and kept; key events: modifiers down, key down/up, modifiers up | `platform/virtual_keyboard.rs`; created in `main.rs` `run_daemon`. Wayland only: on X11 enigo still presses the shortcut (see below) | `shortcut_becomes_key_events`, `every_key_of_a_shortcut_is_registered_and_escape_is_not`, `all_keys_are_released_after_a_failure`. Creating the device and pressing real keys: not run | built; live desktop check open |
| F2 | On Wayland without uinput access the paste is NOT attempted with `wtype` (it would type a letter): notify what is missing, leave the spot out, no Enter. X11 keeps enigo as its fallback | `output/clipboard.rs` `can_press`, `NO_KEYBOARD`; `app.rs` `delivery` | `a_paste_without_a_keyboard_is_left_out_without_enter` | built; live desktop check open |
| F3 | "slash" + an exact command name (built-in, local or remote) anywhere becomes `/name` in the text; longest name wins; never a near-miss, never "splash"; it does not change whether Enter is pressed. "slash wait what slash talk slash paste" -> `/wait-what /talk <paste>` | `voice_commands/mod.rs` `mark_commands`, `text_as_heard` | `exact_names_after_slash_become_commands_anywhere`, `commands_and_pastes_mix_in_one_dictation`, `slash_paste_is_never_a_command`, `dictations_are_delivered_and_logged_with_the_marker` | done |
| F4 | Inline commands survive cleanup: when the text sent to the LLM has one, the measured instruction is added; if one is missing from the reply, use the local cleanup | `format/prompt.rs` `with_command_rule`; `voice_commands/mod.rs` `inline_commands`, `keeps_spoken_parts`; `app.rs` `format_transcript` | `command_rule_is_added_only_for_an_inline_command`, `inline_commands_are_found_in_text`, `a_lost_inline_command_uses_the_local_cleanup` | done |
| F5 | The older clipboard output (`clipboard_apps`) presses its Ctrl+V the same way on Wayland, since it has the same fault | `output/clipboard.rs` `paste_wayland`; without access `app.rs` `paste_or_type` types the text on one line, without Enter, and says so once per daemon run | `text_that_cannot_be_pasted_is_typed_and_reported_once`, `text_that_cannot_be_delivered_is_reported_once_with_the_first_reason`; the key press: none, needs a Wayland desktop | built; live desktop check open |

This replaces S6 for exact names. Measured: `/talk`-style names in the LLM text kept 54 of 60
without the instruction, 60 of 60 with it. A virtual keyboard on little-lenovo delivered
ctrl+shift+v at the kernel level (device ready after 12 ms, read back from the grabbed device).
Accepted cost: "slash cost by half" mid-sentence becomes "/cost by half".

- F1 on X11: the device has no Escape key, so that the auto-enter Escape watcher skips it. udev then
  tags it as keys, not as a full keyboard, and Xorg is expected to ignore it: the paste would be lost
  without an error. Not checked on an X11 desktop; enigo works there, so it stays.
- A full stop, "?" or "!" between a command and a command or paste right after it is dropped, also at
  the end of a short argument that ends in a command ("Slash talk slash wait, what?").
- Text of commands and pastes alone skips the LLM, as text of pastes alone already did.

### Rulings after the follow-up review (2026-12-29)

- "slash name" stays as spoken words where it is part of a path: the word next to it is "dot" or
  "tilde", or it is chained to another "slash" that is neither a known command nor "paste"
  ("src slash config slash app dot rs"). Everywhere else an exact name is still a command, so
  "import slash export" may come out as "import /export": accepted, commands come first.
- The reply check accepts a command the LLM joined to the word before it ("src/config"), so a
  joined path no longer throws away the cleanup.
- An inline command does not reach across ".", "?", "!", "," or a line break after "slash". The
  leading command keeps today's rule.
- When the paste shortcut cannot be pressed, text for a `clipboard_apps` app is typed instead.

Choices made while building these rulings:

- A row of "slash name" parts is a path as a whole: in "src slash config slash agents slash app dot
  rs" neither known name becomes a command. A part before a command counts when it is one word
  ("slash app slash config"). A comma or the end of a sentence ends the row.
- The end of a sentence also ends the name: "slash status. Harness the power" is `/status`. A comma
  inside a name is still a pause ("slash wait, what").
- "slash paste" follows the same rule for ".", "?", "!" and a line break, not for a comma: the
  engine writes "Slash, Paste", and an existing test keeps that. At the start of a dictation it
  keeps the old rule.
- The reply check counts a name also where it was said as part of a path, so "src/config" does not
  stand in for a lost `/config`.
- Typed instead of pasted, the text goes on one line without Enter, because a terminal would run it.
- Access to `/dev/uinput` comes from `TAG+="uaccess"` in a rules file numbered below 73. Checked in
  `73-seat-late.rules` (systemd 255), `man udev` and the systemd v255 sources; the rule itself has
  not been installed anywhere.

### Follow-up closed out (2026-12-29)

Three review rounds: 7 findings, all fixed; the last round found nothing new. Known and left open:
- X11 only, older: a failed Ctrl release in `paste_x11` is still treated as a failed paste.
- Wayland, older: the exit code of `wl-copy` is ignored, so a failed copy would paste the old clipboard.
- No test guards "a failed Enter does not deliver the text again" or replacing the virtual keyboard.
- Live check open: "slash paste" into a real window on COSMIC.
- The virtual-keyboard stand-in for Windows and macOS has not been compiled.
- No test runs the real "can paste" check; the stub stands in for it.

After the audit (nothing claimed but missing):
- Also fixed beyond the 7 findings: a failed Enter no longer delivers the text again (it is only
  logged), and text starting with "-" is typed (`wtype --`).
- A paste that fails for any reason, not only missing access, is typed instead. Now tested.
- The virtual keyboard is created at the start-up check, retried while missing, and replaced after a
  failed key release: F1's "created once" is not exact.
- "Anywhere" in F3, S6 and S9 is limited by the rulings above: not in spoken paths, not across a
  sentence end, and for command names not across a comma.

