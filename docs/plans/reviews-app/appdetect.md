# Review: module "appdetect" (focused-app detection on COSMIC, paste keys per app)

Reviewed: `git diff 3a67120..194c8ac`, review checkout HEAD `ea5765f` (read only, nothing written there).
Verdict: **9 findings — 2 major, 7 minor. No blocker.** The watcher thread is well built: it did not
panic, spin, leak or keep a stale app in any probe I could construct, the window title stays on the
computer, and old configs load. The two majors are both about what detection *means* on a real COSMIC
desktop, not about the code's mechanics. Finding 1 could not be settled on this machine (no
compositor); one check on little-lenovo settles it.

Suite, unchanged sources: `LIBCLANG_PATH=/usr/lib/llvm-18/lib harness gate -- cargo test --offline`
→ 448 passed, 0 failed (log `…/logs/20261229T224819Z-cargo-test.log`).

## How the findings were checked

Scratch copy of `194c8ac`: `/tmp/claude-1000/s/134541153340/scratchpad/fable-appdetect/src`, own
`target/`, logs in `…/fable-appdetect/logs/`. Three kinds of run:

1. **Probe tests** appended to the copy's `src/context/cosmic.rs` (`mod probes`, text kept in
   `…/fable-appdetect/probe/probes.rs`). They reuse the builder's fake-compositor `Peer` and add: 18
   malformed or unexpected events, the whole `watch` loop against a socket in a temp runtime folder,
   20,000 open/close cycles, and small unit probes. Run with
   `harness gate -- cargo test --offline --bin vox-forge probes:: -- --ignored --nocapture --test-threads=1`
   (logs `…225753Z`, `…225825Z`, `…230900Z`). Lines quoted as "probe:" come from those logs.
2. **One mutation batch** (`…/probe/mutate.py`, seven deliberate breaks at once), then the full suite
   (log `…230948Z`): still 448 passed. Each surviving break is named in findings 4–7.
3. **The real binary** (`cargo build --offline`, log `…231032Z`) running `vox-forge test context`
   against a 50-line stand-in compositor (`…/probe/fakecomp.py`) and in bare environments, with `HOME`
   pointed at the scratch folder. No keys were pressed and no other machine was contacted.

Two things about my own runs: one probe hung for nine minutes on a lock my own `println!` took twice
(fixed in the probe, not a defect in the module; I stopped that one process by its PID). And one run
of the binary with `DISPLAY=:99` stalled 20 s against a shared Xvfb on this machine and never again
in 12 repeats — see Set aside.

## The five invariants

1. **The window title never reaches the cleanup LLM — holds.** `grep -rn window_title src` shows three
   uses outside detection: `resolve_mode` (picks the template, local), `println!` in `test context`,
   and tests. `build_system_prompt` no longer has the parameter, the four templates have no title
   placeholder, the corrections text sent to the LLM is built from `formatted`/`correction` only, and
   no log line carries the title. `the_window_title_never_reaches_the_llm` records prompt plus
   transcript in all five modes and would fail if the title came back. The app id is sent, as the
   README now says.
2. **Terminal keys in terminals and for unknown apps, the other keys only for a known non-terminal,
   looked up right before the keys — holds in the code, with two reservations.** `App::paste_keys`
   (`src/app.rs:236`) is the only decision point and both output paths call it immediately before
   `press()` (`typing.rs:90`, `clipboard.rs:60`, `:95`); the 100 ms wait after the keys moved into
   `press()` and is still there. Reservations: "known" rests on COSMIC's *activated* flag (finding 1),
   and no test would notice the output layer ignoring the look-up (finding 5).
3. **Ordinary dictation into Ghostty and COSMIC Terminal is typed with auto-enter — the mechanics
   hold, the text may not be the same.** Neither id matches the default `clipboard_apps`
   (`ghostty_and_cosmic_terminal_are_typed_into_by_default`), and the typed path is untouched. But
   the formatting mode for those windows now follows words in the terminal's title (finding 2).
4. **The background thread — holds on every clause I could test.**
   - *Panic:* 18 bad inputs, none panicked. probe: unknown opcodes, a title cut short, a state event
     with no array, an unknown output or workspace object, a duplicate window id, a null id, a
     four-byte header and a display error each end `listen` with an error (reconnect follows); an
     event for an object that never existed, a non-UTF-8 title, a five-byte state, `closed` twice, a
     removed global and the old version-1 `toplevel` event are ignored and the connection is still
     followed. Production code in the diff has no `unwrap`/`expect`.
   - *Spin:* probe: `reconnect attempts in 10 s: [3.00s, 6.01s, 9.01s]`; `cpu ticks in 7 s without
     any socket: 1`; `cpu ticks in 3 s idle, unsupported: 0`.
   - *Leak:* probe: 20,000 open/close cycles, `windows kept 0`, RSS 17,960 → 18,024 kB, the handle id
     is reused (always 6). Closed windows are dropped at the next `done`; 500 windows closed with no
     `done` after them are kept until one comes (probe: `windows kept 500`) — bounded by what closes
     between two updates, not growth.
   - *Block a query:* `focused()` takes one mutex that the thread holds only inside an event handler;
     the thread sleeps and reads without it. Real binary, compositor that never answers: `test
     context` returns `unknown` after its 3 s limit.
   - *Stale app:* probe (whole `watch` loop): `forgotten after 1.09ms` once the socket closes, unknown
     for the 10 s without a compositor, `known again after 1.12ms` when one is back, no restart.
   Note: winit's features switch `wayland-backend` to the system libwayland (loaded at run time), so
   that is what the daemon and these tests run on (`cargo tree -e features -i wayland-backend`).
5. **Old configs load; the daemon starts on X11, Sway, Hyprland and with no compositor — holds.**
   Both new settings have serde defaults (`an_older_voice_commands_section_keeps_its_values`).
   Session choice is env-only: Hyprland, then Sway, then other Wayland, then X11
   (`detect_session_wayland_before_xwayland_and_after_sway`); no thread starts outside "other
   Wayland". Real binary: no env → 0.10 s; `SWAYSOCK`/`HYPRLAND_INSTANCE_SIGNATURE` set → 0.06 s,
   unknown; Wayland env with no socket → unknown after 3 s; a compositor without the two protocols →
   logs once and uses xdotool. All exit 0. `cargo metadata --locked --offline` exits 0.

## Findings

### 1. MAJOR (unverified off-device) — `src/context/cosmic.rs:149`
**"Activated" is taken to mean "has the keyboard", and more than one activated window makes the app
unknown.** The vendored protocol defines the state as "the same meaning as … xdg-toplevel"
(`protocols/cosmic-toplevel-info-unstable-v1.xml:210`), and xdg-shell says of it: "Do not assume this
means that the window actually has keyboard or pointer focus" (`wayland-protocols-0.32.10/…/xdg-shell.xml:870`).
A compositor may keep one activated window per monitor, and may leave the last-focused window of a
hidden workspace activated; my recollection of cosmic-comp is that it does both, but I could not read
its source or run it here.
- Scenario: Ghostty was last used on workspace 1 (or sits on the second monitor); Ryan works in COSMIC
  Edit on workspace 2 and says "slash paste". Two windows are activated → `focused()` returns unknown
  → Ctrl+Shift+V is pressed in the editor → nothing is pasted. That is the bug this feature was built
  to remove, back whenever another workspace or monitor holds a window. Auto formatting rules also
  stop applying in that state.
- Evidence: real binary against the stand-in compositor with two activated windows prints
  `App: unknown`; with one, `App: com.system76.CosmicEdit`. probe: `two activated: app=unknown
  known=false -> terminal keys=true`. The plan's five on-device checks have no step with a second
  workspace or monitor, and its measurement does not say how many workspaces held windows.
- Check that settles it (one minute on little-lenovo): put a window on a second workspace, focus it,
  go back to workspace 1 and run `vox-forge test context` in Ghostty; repeat with an external monitor.
  `App: unknown` confirms the finding. If exactly one window is ever activated, close this as not a
  defect.
- Direction if confirmed: count only activated windows on workspaces that are showing (the same
  protocol reports workspace membership from version 3, plus `ext_workspace_v1` for which are
  active). Two monitors stay ambiguous with these protocols; unknown is the right answer there and
  the README should say so.
- Scope: module.

### 2. MAJOR — `src/format/prompt.rs:160` (reached from `src/app.rs:587`)
**With the app known, a word in a terminal's title now switches everyday dictation into email or chat
formatting, and email formatting adds paragraph breaks that are typed as Enter.** Before this change
the app was unknown on COSMIC and the mode was always standard. The auto rules match substrings of
the window title, and a terminal's title is whatever the shell or Claude Code puts there.
- Scenario: Ryan dictates a two-topic prompt into Claude Code in a Ghostty window titled "✳ Fix the
  mail import". Mode resolves to email; `prompts/format_email.txt:15` tells the LLM to "Insert
  paragraph breaks at natural topic transitions"; ordinary dictation is typed as is, and "a typed
  line break is Enter" (`src/app.rs:1518`, README line 366). The first paragraph is submitted on its
  own, mid-dictation. A title with "teams", "signal" or "slack" gives chat style instead (lighter
  punctuation, emoji).
- Evidence — probe: `mode for Ghostty titled "✳ Fix the mail import": Email (before detection:
  Standard)`; `"✳ Review teams rota": Chat`; `"✳ Signal handling in the daemon": Chat`;
  `"ryan@little-lenovo: ~": Standard`. (Titles with "code", "claude", "vim", "cursor", or "zed" as in
  "Authorized", give code mode, whose template is written for prompts to a coding assistant — fine.)
- The plan accepts that auto rules start to apply and says Ryan was told, with a Gmail tab as the
  example; it also rules out changing the rules. The terminal case is the part nobody named, so this
  is a decision for Ryan rather than a plain bug. I do not know whether his config keeps
  `default_mode = "auto"` (the default).
- Direction: for an app in `terminal_apps`, leave the title out of the match, or tell Ryan in these
  words and let him choose `default_mode`.
- Scope: module.

### 3. MINOR — `src/config.rs:675`
**The default terminal list misses common terminals, and for those "slash paste" now presses Ctrl+V
where it pressed `paste_shortcut` before.** This reaches Hyprland, Sway and X11 users too, where the
app was already detected.
- Scenario: a Sway user with `paste_shortcut = "shift+insert"` for urxvt upgrades; "slash paste" in
  urxvt now presses Ctrl+V, which a shell takes as "insert the next key literally". No notice.
- Evidence — probe: `is_terminal` is false for `URxvt`, `st-256color`, `com.raggesilver.BlackBox`,
  `io.elementary.terminal`, `dev.warp.Warp`, `rio`, `mate-terminal`, `lxterminal`, `qterminal`,
  `sakura`, `terminology`, `org.contourterminal.Contour`, `kgx`, `guake`, `Tilda`, `deepin-terminal`,
  `cool-retro-term`, `UXTerm`, `org.gnome.Ptyxis.Devel`. Ghostty and COSMIC Terminal are covered.
- Direction: add them to the defaults. Scope: module.

### 4. MINOR — `src/context/cosmic.rs:265`
**Nothing tests the reconnect loop, so "forgets the app when the connection is lost" and "pauses
before reconnecting" can break unseen.** `a_lost_connection_leaves_the_app_unknown` calls `reset()`
on a watcher that has no windows, so its "unknown" assertions pass whatever `reset()` does.
- Evidence: with `shared.windows.0.clear()` removed from `reset()`, `monitor.reset()` removed from
  `watch`, and the 3 s sleep removed, the suite still passes (448). My probe of the whole loop
  (bind a socket in a temp folder, lose it, count attempts) does catch all three.
- Direction: take the socket source or the pause as a parameter of `watch` and test the loop the way
  the probe does. Scope: module.

### 5. MINOR — `src/output/clipboard.rs:60`
**No test fails if the output layer ignores the looked-up keys.** The two tests that name this
(`text_for_a_clipboard_app_is_pasted_with_the_keys_of_the_app`, `the_app_is_looked_up_again_for_each_paste`)
assert on `StubOutput`, which calls the look-up itself (`src/app.rs:1066`, `:1085`).
- Evidence: with both clipboard paths pressing a fixed Ctrl+V again and `typing.rs:90` pressing the
  default keys, the suite still passes. What the tests do prove is that `App` hands over a look-up
  that gives the right keys per app.
- Direction: let `paste_text` and the segment step take the "press" action, as `perform_steps`
  already does for steps, and assert the shortcut it receives. Scope: module.

### 6. MINOR — `src/context/linux.rs:155`
**The xdotool look-up kept for compositors without the two protocols has no test.** Evidence:
replacing it with "unknown" leaves the suite green. A regression would make every XWayland app
unknown on GNOME and KDE. Direction: one test with a watcher in the unsupported state. Scope: module.

### 7. MINOR — `src/app.rs:1606`
**The reload test no longer checks which setting the notification names.** It asserts the text
contains "paste_shortcut", which both setting names do. Evidence: with the two names swapped in
`PasteShortcuts::from_config` the suite still passes; the user would be told to fix the wrong line.
Direction: assert the full setting name and the bad value. Scope: module.

### 8. MINOR — `src/context/cosmic.rs:287`
**The scan for any `wayland-*` socket is built for a state in which dictation does not work anyway,
and can attach to the wrong compositor.** It runs only when `XDG_SESSION_TYPE=wayland` is set and
`WAYLAND_DISPLAY` is not; then `wtype` and `wl-copy` have no display either. With a nested or second
compositor in the same runtime folder it reports that one's focused app. Lowest rung that holds: not
needed — connect only to `WAYLAND_DISPLAY` (what `wayland_client::Connection::connect_to_env` does).
Scope: module.

### 9. MINOR — `src/context/cosmic.rs:80`
**The one-second grace for a closed window is not needed.** It keeps reporting a closed app as
focused (probe: 300 ms after the last window closed, `focused Some("com.mitchellh.ghostty")`) to
avoid a moment of "unknown" that is the safe answer and lasts one compositor update. Removing the
window on `closed` drops `closed_at`, the constant and the clock parameter of `focused`. Lowest rung:
not needed. Lowest priority of the nine. Scope: module.

## The six dimensions, briefly

1. Security and correctness: no new input reaches a shell (xdotool, hyprctl, swaymsg arguments are
   constants); the socket is the user's own compositor in a 0700 folder; the title is not logged or
   sent. Findings 1–3.
2. Simplification: findings 8 and 9. The double bookkeeping (pending/current), the unsupported state,
   the `PasteKeys` look-up and the vendored protocol with its stub each earn their place.
3. Abstraction: one trait method added with a default (`wait_until_ready`), one enum variant; OS code
   stays in `src/context` and `src/platform`. Nothing speculative beyond finding 8.
4. Reuse: `Shortcut`, `Modifier` and the existing detector trait are reused; the session rule repeats
   `platform::is_wayland` in two lines to keep its env-injection test seam — not a finding.
5. Test integrity: findings 4–7. Input classes for the watcher (the compositor is its caller): empty
   and missing protocols are tested; malformed had no test (my probe: survived); huge and concurrent
   have none (probe: 20,000 cycles fine; queries share one mutex); unauthorised cannot reach it.
6. UX and wording: the notification names the config key and the keys used instead; README explains
   both settings and that the app name, not the title, goes to the LLM. No screen surface changed.

## Set aside

- The five on-device checks in the plan (app ids shown in Ghostty and COSMIC Terminal; "slash paste"
  pastes once in Ghostty, COSMIC Edit and Chrome; typed dictation with Enter; closing the last window;
  compositor restart) — not run: no compositor here. Belongs to the on-device check; finding 1 adds a
  sixth.
- Real key presses (virtual keyboard, enigo) — not exercised, by rule. Finding 5 is the test-side
  consequence.
- Whether cosmic-comp sends `done` after a window closes with nothing else changing — unknown; either
  way memory is bounded (invariant 4).
- Keyboard focus on a launcher or panel pop-up while a window stays activated — part of finding 1's
  check.
- The X look-up on GNOME or KDE Wayland relies on the compositor clearing X's active window when a
  native window takes focus — out of scope: unchanged code, cannot be run here.
- `DISPLAY=:99 vox-forge test context` stalled 20 s once against a shared Xvfb and not in 12 repeats;
  the xdotool call has no time limit and is now also made before each paste on X11 — out of scope:
  unchanged code, not reproduced, and the same stall already held up every dictation before.
- Apps with a terminal inside them (VS Code) get the app keys — out of scope: the list is the user's
  to extend.
- `Config::save` writes the new default list into the user's file, pinning it — out of scope: every
  default list already behaves so.
- The Windows detector always says unknown and macOS has none — out of scope: untouched.
- The wire tests need libwayland-client on the build machine — out of scope: present here; worth a
  line in the build notes.
- Non-goals (when Enter is pressed; new modes or changed rules): the diff changes neither. Finding 2
  is the effect of the unchanged rules on newly known terminals.
- Database and light/dark/width standing rules — out of scope: no store and no screen in this diff.
- Protocol file licence — checked: the vendored XML carries its own permissive notice; no GPL code.
- The fleet's audit skills (`security-audit`, `architecture-guardian`, `test-integrity`, `ux-design`)
  are not in this session; `simplify` edits code, so it was not used. The dimensions were walked by
  hand.

## Verdict

9 findings: 2 major, 7 minor, all in this module. Settle finding 1 on little-lenovo before calling
the feature done; finding 2 needs Ryan's choice.
