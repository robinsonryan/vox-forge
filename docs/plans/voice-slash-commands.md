# Spoken slash commands and "slash paste"

Status: approved by Ryan 2026-12-29. Starts after calibration-and-wordlist is installed on
little-lenovo. Tier: LIGHT.

## Requirements

| ID | Requirement | Status |
|---|---|---|
| S1 | A dictation whose first word is "slash" is matched against known command names, longest run first, ignoring case, spaces, hyphens and punctuation ("Slash Wait, what?" -> `/wait-what`) | open |
| S2 | Near-misses and sound-alikes match too ("Slash Q, add" -> `/queue add`); safe only because the list is short and closed | open |
| S3 | The command is never sent to the LLM; only the words after it are cleaned up | open |
| S4 | No clear match: type the best guess and do NOT press Enter | open |
| S5 | "slash" anywhere but first is ordinary text, except "slash paste" (S7) | open |
| S6 | Command list comes from harness-dev (skills and commands) plus Claude Code built-ins, refreshed automatically, cached so it works offline | open |
| S7 | "slash paste" anywhere in a dictation is replaced by the current clipboard text at that spot | open |
| S8 | Clipboard text is never sent to the LLM and never written to the log or the corrections file (it may be a password) | open |
| S9 | Clipboard is read before output starts, because clipboard-mode output overwrites it, and the original is restored afterwards | open |
| S10 | Multi-line clipboard text goes in as a paste, not keystrokes, so its line breaks do not press Enter | open |
| S11 | Empty or non-text clipboard: leave the words out, notify, do not press Enter | open |
| N1 | Non-goal: spoken file paths (Ryan: leave for now) | excluded |

## Evidence

Engine v3 on synthetic speech: "Slash talk.", "Slash Wait, what?", "Slash tail drop file.",
"Slash Q, add, Fix the login page." Still to run: seven more commands and two decoys
("We need to slash the price", "The date or slash time field"). Real voice untested.
