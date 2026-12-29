# Review brief: module "followup" (paste keys and inline slash commands)

Repository: Rust desktop dictation app. Review read-only in /home/ryanrobinson/dev/rust/apps/vox-forge/.claude/worktrees/pastefix, branch fix/paste-keys-inline-commands:
`git diff 4b73145..73eb303 -- src README.md`. Requirements: rows F1-F5 in docs/plans/voice-slash-commands.md.

Load-bearing invariants:
1. A paste either presses the full shortcut through the kernel virtual keyboard or does nothing (spot left out, notified, no Enter):
   on Wayland it can never type a bare letter. Modifiers can never stay held down after an error or at exit.
2. Inline replacement happens only for "slash" + an exact known name; everything else in ordinary dictation is unchanged, and an
   inline command never changes whether Enter is pressed or makes a leading command clear. clear/exit/quit/logout at the start still
   need an exact match.
3. No words lost, including when the LLM drops a command (local cleanup) and with several commands and pastes together.
4. The virtual device cannot disturb other input: only the needed keys, and the Escape watcher ignores it.
5. The daemon still starts and dictates when /dev/uinput is missing or not permitted.

Project rules: cargo only; no unwrap() in production code; platform code only in src/platform; no blocking work on the async runtime
beyond the existing output layer. Do not edit code or commit. Never press real keys, and send nothing to other machines.
Tests: LIBCLANG_PATH=/usr/lib/llvm-18/lib harness gate -- cargo test <filter>, only what a finding needs. Scratch builds go in a new
directory under /tmp/claude-1000/s/134541153340/scratchpad.
Write /home/ryanrobinson/dev/rust/apps/vox-forge/.claude/worktrees/pastefix/docs/plans/reviews-voice/followup.md and /home/ryanrobinson/dev/rust/apps/vox-forge/.claude/worktrees/pastefix/docs/plans/reviews-voice/followup.findings.json.
