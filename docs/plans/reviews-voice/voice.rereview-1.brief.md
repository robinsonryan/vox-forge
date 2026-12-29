# Re-review brief, round 1: module "voice"

Review read-only in /home/ryanrobinson/dev/rust/apps/vox-forge/.claude/worktrees/integration, branch feature/voice-commands. Fix diff: `git diff fac4fbd..b90c71b -- src README.md`. Check findings 1-8 of
/home/ryanrobinson/dev/rust/apps/vox-forge/.claude/worktrees/integration/docs/plans/reviews-voice/voice.findings.json (scenarios in voice.md): is each gone, and did the fixes break anything?
Accepted by design: a dictation starting with "slash" + a command name always runs it ("Slash cost by half"); "slash paste" anywhere
pastes; line breaks become spaces in command/paste dictations; "Slash stats" is typed as /status without Enter.
Invariants: Enter only on a clear match and only after every delivery step succeeded; protected names (clear, exit, quit, logout)
only on an exact match; ordinary dictation unchanged; clipboard contents never typed, sent, logged or stored; no words lost.
The orchestrator is changing only tests in src/config.rs and src/providers/registry.rs meanwhile: ignore those files.
Do not edit code or commit. Tests: LIBCLANG_PATH=/usr/lib/llvm-18/lib harness gate -- cargo test <filter>, only what a finding needs.
Write /home/ryanrobinson/dev/rust/apps/vox-forge/.claude/worktrees/integration/docs/plans/reviews-voice/voice.rereview-1.md, update the findings file, run harness findings-check on it.
