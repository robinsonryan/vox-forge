# Spoken slash commands and "slash paste"

Tier: LIGHT. Approved by Ryan 2026-12-29. Starts from feature/dictation-integration.

Load-bearing invariant: Enter is pressed after a slash command only when the match is clear,
and clipboard contents never reach the LLM, the log or the corrections file.

## Ledger

| ID | Requirement | Implementation | Tests | Status |
|---|---|---|---|---|
| S1 | A dictation whose first word is "slash" is matched against the known command names, longest run of words first (up to 4), ignoring case, spaces, hyphens and punctuation: "Slash Wait, what?" -> `/wait-what`; "Slash code review high." -> `/code-review high` | | | open |
| S2 | Clear near-misses match too: a sound-alike table for letter names ("Q"/"cue" -> queue) and a high-similarity spelling match that has no close runner-up. `clear`, `exit`, `quit`, `logout` match exactly or not at all | | | open |
| S3 | "splash" or "flash" as the first word counts as "slash" only when an exact command name follows ("Splash details." -> `/details`; "Flash sales are up" is text) | | | open |
| S4 | The command name is never sent to the LLM. Words after it: up to three are kept as heard, without the sentence capital and final full stop ("high", "file"); longer text goes through the normal cleanup | | | open |
| S5 | "slash" first but no clear match: type "/" + the closest name, or the first word heard when nothing is close, then the rest; do NOT press Enter; notify that the command was not recognised | | | open |
| S6 | "slash" anywhere else is ordinary text ("We need to slash the price"), except "slash paste" (S9) | | | open |
| S7 | Command names: Claude Code built-ins (constant list) + names in local `~/.claude/skills/*/SKILL.md` and `~/.claude/commands/*.md` + the same two folders on `voice_commands.source_host` over ssh (config, empty = off), non-interactive with a short timeout | | | open |
| S8 | The list refreshes in the background at start, hourly and on config reload; the last good list is cached in the data dir, so an unreachable host keeps the old one; a refresh never delays a dictation or the start of the daemon | | | open |
| S9 | "slash paste" anywhere in a dictation puts the clipboard at that spot: text before it is typed, the paste shortcut is pressed, text after it is typed; several per dictation work | | | open |
| S10 | Vox Forge never reads the clipboard text: it presses the app's paste shortcut, `voice_commands.paste_shortcut`, default `ctrl+shift+v` (terminals and most apps). This also keeps multi-line text from pressing Enter | | | open |
| S11 | The spot survives cleanup: a marker stands in for it in the LLM text; if the reply does not hold exactly the same number of markers, use the local fallback cleanup instead. The marker is never typed, logged as text only | | | open |
| S12 | Empty clipboard or no text type on it (checked by type, not content): leave the spot out, notify, do not press Enter | | | open |
| S13 | Enter (auto-enter, Escape window, `--no-enter`) happens once, at the very end | | | open |
| S14 | Config `[voice_commands]`: `enabled` (default true), `source_host` (default empty), `paste_shortcut`; old configs load; README documents it; CLI `vox-forge commands` prints the known names and where each came from | | | open |
| S15 | The "room is loud" warning appears only when the capped threshold is less than 5 dB above the noise floor (today: floor -55.7, threshold -48 is fine) | | | open |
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

## Decisions

- Match in code, not in the LLM: the LLM turned a request into a shell command in tests.
- Press the paste shortcut instead of typing clipboard text: nothing private is handled and line
  breaks are safe. Ctrl+V does not paste in terminals.
