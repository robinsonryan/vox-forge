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
| A1 | On COSMIC the focused window's app id and title are known, from one connection kept open by a background thread, so a query never waits for the compositor | `context/cosmic.rs` (`FocusWatcher`, `Windows`; the socket is `WAYLAND_DISPLAY` or `wayland-0`), used by `context/linux.rs` in every Wayland session that is not Hyprland or Sway | `context::cosmic::tests` (bookkeeping; `the_events_of_a_window_become_the_focused_app` speaks the wire format; `only_the_named_socket_or_wayland_0_is_used`) | built; needs the COSMIC desktop |
| A2 | Connection lost, protocol missing or no window focused: the app is unknown, dictation works as today; the thread reconnects with a pause and never spins or panics | `cosmic.rs` `watch`, `listen`, `Monitor::reset`; 3 s pause. Protocols missing: the xdotool look-up stays, so only XWayland apps are known. A closed window is forgotten at once | `the_watcher_forgets_pauses_and_connects_again`, `a_lost_connection_leaves_the_app_unknown`, `a_closed_window_without_a_successor_is_unknown_at_once`, `a_compositor_without_both_protocols_is_unsupported_until_it_has_them`, `no_or_several_focused_windows_and_no_app_id_are_unknown`, `the_x11_lookup_answers_only_for_a_compositor_without_the_protocols` | built; needs a compositor restart on COSMIC |
| A3 | "slash paste" presses `paste_shortcut` (Ctrl+Shift+V) in terminals and when the app is unknown, and Ctrl+V in every other app. The app is looked up right before the keys are pressed | `app.rs` `App::paste_keys`, called through `output::PasteKeys` at each paste | `each_app_gets_its_own_paste_keys`, `the_app_is_looked_up_again_for_each_paste`, `each_paste_presses_the_keys_looked_up_for_it` | built; needs real keys |
| A4 | Terminals are a config list with defaults that include Ghostty and COSMIC Terminal; the keys for other apps are a setting too | `config.rs` `terminal_apps`, `app_paste_shortcut`, `VoiceCommandsConfig::is_terminal`; `app.rs` `PasteShortcuts` | `terminals_are_known_by_their_app_ids`, `terminals_can_be_configured`, `an_older_voice_commands_section_keeps_its_values`, `an_unusable_paste_shortcut_is_reported_on_reload_and_replaced` | done |
| A5 | Ordinary dictation into Ghostty and COSMIC Terminal is still typed, with auto-enter as today; detection does not move them to the clipboard path | No change needed: the default `clipboard_apps` match neither app id | `ghostty_and_cosmic_terminal_are_typed_into_by_default` | done |
| A6 | The clipboard path (`clipboard_apps`) uses the same per-app keys instead of always Ctrl+V | `output/clipboard.rs` `paste_text` takes the same `PasteKeys` | `text_for_a_clipboard_app_is_pasted_with_the_keys_of_the_app`, `the_looked_up_keys_are_pressed_while_the_text_is_on_the_clipboard` | built; needs real keys |
| A7 | The window title is never sent to the cleanup LLM. It is used on this computer only, to pick the formatting mode, and not at all for a terminal | `format/prompt.rs` `build_system_prompt` and `prompts/*.txt` have no title; `resolve_mode` still uses it; `App::formatting_mode` leaves out the title of a terminal | `the_window_title_never_reaches_the_llm`, `the_title_of_a_terminal_does_not_pick_the_formatting_mode`, `every_llm_template_has_terms_and_never_answers` | done |
| A8 | `vox-forge test context` shows the detected app on COSMIC | `main.rs` waits up to 3 s for the first window list (`WindowDetector::wait_until_ready`) | `the_events_of_a_window_become_the_focused_app` covers the wait | built; needs the COSMIC desktop |
| N1 | Non-goal: changing when Enter is pressed, per app or otherwise | | | - |
| N2 | Non-goal: new formatting modes or changed auto rules | | | - |

Rulings
- The protocol file is vendored under `protocols/` (its own permissive licence) and compiled with
  wayland-scanner: the published `cosmic-protocols` crate is GPL-3.0-only and this project is MIT.
- With an app known, the existing `formatting.auto_rules` start to apply on COSMIC (email style in a
  Gmail tab, for example). That is what `default_mode = "auto"` asks for; told to Ryan.
- The settings are next to `paste_shortcut` in `[voice_commands]`. `paste_shortcut` now means terminals
  and unknown apps.
- More than one window marked as focused counts as unknown, so the terminal keys are pressed.
- `protocols/cosmic-workspace-stub.xml` is ours: the COSMIC file names that interface in two old events,
  and the generated code needs the type.

To check on little-lenovo
1. `vox-forge test context` in Ghostty and COSMIC Terminal shows their app ids and titles.
2. "slash paste" in Ghostty, COSMIC Edit and Chrome pastes once each; also when the focus moves while the
   text is formatted.
3. Ordinary dictation into Ghostty and COSMIC Terminal is typed, and Enter follows.
4. Close the last window, then dictate: nothing crashes and the app is unknown.
5. Log out and in, or restart cosmic-comp: detection works again without a daemon restart.
- After review: for an app in `terminal_apps` the window title is not used to pick the formatting
  mode, only the app id. A terminal's title is whatever the shell or Claude Code puts there ("Fix the
  mail import" chose email style, whose paragraph breaks are typed as Enter). Dictation into Ghostty
  keeps the standard style it has today.
- "Activated" does mean keyboard focus on COSMIC (cosmic-comp aef7e8b, `update_active`).

## After the audit (2026-12-29)

Nothing claimed but missing; no defect on COSMIC. Accepted and recorded:
- A2: "protocol missing" does not mean unknown. On a Wayland desktop without the two protocols (GNOME,
  KDE) `xdotool` still answers for XWayland apps, and can name the app focused before, so a native
  terminal there may get Ctrl+V. Ryan's machines run COSMIC.
- A3: the look-up before a paste runs inside the output layer. On COSMIC it reads memory; on X11 it
  starts `xdotool` twice, without a time limit, like the look-up that was there before.
- A1: the session type is read once at start. A daemon started without `WAYLAND_DISPLAY` and
  `XDG_SESSION_TYPE=wayland` has no detection until it restarts; little-lenovo's service has both.
- A5's auto-enter is unchanged code (Enter does not depend on the app); its test covers the typed path
  only. A8's wait is tested in the watcher, not through the command.
- Sixth on-device check: with a launcher or panel pop-up open, which window counts as focused.

