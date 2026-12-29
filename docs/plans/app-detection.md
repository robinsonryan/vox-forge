# App detection on COSMIC, and the right paste keys per app

Ryan, 2026-12-29: "slash paste" works in the terminal but not in a text editor. He chose detecting the
focused app over Shift+Insert, a second phrase, or typing the clipboard.

Measured on little-lenovo (cosmic-comp 1.0.0): `ext_foreign_toplevel_list_v1` v1 plus
`zcosmic_toplevel_info_v1` (bound at v2) list the windows; state 2 (activated) marks the focused one.
The state arrives with the info object's `done` event, about 290 ms after a fresh connection asks.
App ids seen: com.mitchellh.ghostty (his terminal), com.system76.CosmicEdit, google-chrome,
chrome-<id>-Default (web apps).

| ID | Requirement | Implementation | Tests | Status |
|---|---|---|---|---|
| A1 | On COSMIC the focused window's app id and title are known, from one connection kept open by a background thread, so a query never waits for the compositor | | | open |
| A2 | Connection lost, protocol missing or no window focused: the app is unknown, dictation works as today; the thread reconnects with a pause and never spins or panics | | | open |
| A3 | "slash paste" presses `paste_shortcut` (Ctrl+Shift+V) in terminals and when the app is unknown, and Ctrl+V in every other app. The app is looked up right before the keys are pressed | | | open |
| A4 | Terminals are a config list with defaults that include Ghostty and COSMIC Terminal; the keys for other apps are a setting too | | | open |
| A5 | Ordinary dictation into Ghostty and COSMIC Terminal is still typed, with auto-enter as today; detection does not move them to the clipboard path | | | open |
| A6 | The clipboard path (`clipboard_apps`) uses the same per-app keys instead of always Ctrl+V | | | open |
| A7 | The window title is never sent to the cleanup LLM. It is used on this computer only, to pick the formatting mode | | | open |
| A8 | `vox-forge test context` shows the detected app on COSMIC | | | open |
| N1 | Non-goal: changing when Enter is pressed, per app or otherwise | | | - |
| N2 | Non-goal: new formatting modes or changed auto rules | | | - |

Rulings
- The protocol file is vendored under `protocols/` (its own permissive licence) and compiled with
  wayland-scanner: the published `cosmic-protocols` crate is GPL-3.0-only and this project is MIT.
- With an app known, the existing `formatting.auto_rules` start to apply on COSMIC (email style in a
  Gmail tab, for example). That is what `default_mode = "auto"` asks for; told to Ryan.
