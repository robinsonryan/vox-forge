# Re-review brief: module "followup", round 1

Worktree (read-only for code): /home/ryanrobinson/dev/rust/apps/vox-forge/.claude/worktrees/pastefix, branch fix/paste-keys-inline-commands. Rust desktop dictation app.
Fix diff: `git diff 88e9c65..a734779 -- src README.md docs/plans/voice-slash-commands.md`.
Check findings 1-6 in /home/ryanrobinson/dev/rust/apps/vox-forge/.claude/worktrees/pastefix/docs/plans/reviews-voice/followup.findings.json (details: /home/ryanrobinson/dev/rust/apps/vox-forge/.claude/worktrees/pastefix/docs/plans/reviews-voice/followup.md); all six were set fixed.
Rulings that settle the intended behaviour: "Rulings after the follow-up review" and what follows it in docs/plans/voice-slash-commands.md.

Invariants that must still hold after the fixes:
1. On Wayland a paste presses the full shortcut or does nothing; it can never type a bare letter; modifiers never stay down.
2. Inline replacement only for "slash" + an exact known name; ordinary dictation unchanged; an inline command never changes Enter.
   clear/exit/quit/logout at the start need an exact match.
3. No words lost or typed twice, including when a paste fails after the text was partly delivered and falls back to typing.
4. "Slash wait what? Slash talk slash paste" still gives `/wait-what /talk ` + paste, with Enter.
5. The daemon starts and dictates without /dev/uinput, including into clipboard_apps.

Project rules: cargo only; no unwrap() in production code; platform code only in src/platform; no blocking work on the async runtime
beyond the existing output layer. Do not edit code or commit. Never press real keys; send nothing to other machines.
Tests: LIBCLANG_PATH=/usr/lib/llvm-18/lib harness gate -- cargo test <filter>. Scratch builds go in a new directory under
/tmp/claude-1000/s/134541153340/scratchpad.
Write /home/ryanrobinson/dev/rust/apps/vox-forge/.claude/worktrees/pastefix/docs/plans/reviews-voice/followup.rereview-1.md; update followup.findings.json only where an outcome changes or a finding is new.
