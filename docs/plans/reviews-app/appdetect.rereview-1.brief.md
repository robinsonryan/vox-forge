# Re-review brief: module "appdetect", round 1

Read-only checkout: /home/ryanrobinson/dev/rust/apps/vox-forge/.claude/worktrees/review (detached at d87ef5d). Rust desktop dictation app.
Fix diff: `git diff 2c796cb..d87ef5d -- src README.md docs/plans/app-detection.md`. Check findings 2-9 in /home/ryanrobinson/dev/rust/apps/vox-forge/.claude/worktrees/pastefix/docs/plans/reviews-app/appdetect.findings.json
(details: /home/ryanrobinson/dev/rust/apps/vox-forge/.claude/worktrees/pastefix/docs/plans/reviews-app/appdetect.md). Finding 1 was declined with evidence; do not reopen it without new evidence.
Must still hold: the window title never reaches the LLM; unknown app or terminal -> terminal paste keys, other known app -> the other
keys, looked up right before the press; dictation into com.mitchellh.ghostty and com.system76.CosmicTerm keeps the standard mode, is typed,
and gets auto-enter, whatever the title; a Gmail tab in Chrome still picks email; the watcher thread never panics, spins or serves a
stale app after a lost connection; old config files load, including one with the previous default terminal_apps written out.
The two rewritten tests must not hide a regression.
Rules: no unwrap() in production code; OS code only in src/platform and src/context. Do not edit code or commit, press no real keys, contact
no other machine, never use pkill. Tests: LIBCLANG_PATH=/usr/lib/llvm-18/lib harness gate -- cargo test <filter>; scratch builds in a
new directory under /tmp/claude-1000/s/134541153340/scratchpad.
Write /home/ryanrobinson/dev/rust/apps/vox-forge/.claude/worktrees/pastefix/docs/plans/reviews-app/appdetect.rereview-1.md; update appdetect.findings.json only where an outcome changes or a finding is new.
