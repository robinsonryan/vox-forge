# Review brief: module "dictation" (silence calibration + word list)

Repository: a Rust desktop dictation app. Review read-only in the worktree /home/ryanrobinson/dev/rust/apps/vox-forge/.claude/worktrees/wordlist, branch feature/wordlist.
Diff: `git diff 94af0b5..HEAD -- src prompts README.md`. Requirements: the two ledgers in docs/plans/calibration-and-wordlist.md
(docs/plans/voice-slash-commands.md is a later build: out of scope).

Load-bearing invariants to prove or break:
1. A recording is never auto-stopped while someone speaks at a level seen in the logs (recording peak -15 to -35 dB), whatever was
   heard during calibration: the auto-calibrated threshold can never exceed silence_threshold_max_db on any path (startup,
   recalibrate, reload).
2. After every way a recording ends (hotkey, silence, max length, cancel, error) the capture is stopped, `recording` is None, and
   recalibration works. The cancel fix is in the DictationCommand::Notify arm of src/app.rs; check the other senders of Notify in
   src/state.rs are not harmed by it.
3. The spelling pass never changes ordinary words, never loses or reorders text, and is safe on non-ASCII input (byte slicing).
4. No dictated text is lost between transcription and output, including tag stripping when the dictation itself mentions the tags.

Project rules: cargo only; no unwrap() in production code; no blocking sleep in async code; platform code only in src/platform;
provider concrete types only in main.rs; tests inline. Do not edit code, Cargo.toml or Cargo.lock. The prompt wording was tuned by
measurement (table in the plan): report a contradiction inside a prompt, not style.
Tests: LIBCLANG_PATH=/usr/lib/llvm-18/lib harness gate -- cargo test (338 pass at review start). The host is busy: run only what a
finding needs. The real microphone and LLM cannot be exercised here.
Light tier, no PR: post nothing to GitHub. Write the review to /home/ryanrobinson/dev/rust/apps/vox-forge/.claude/worktrees/wordlist/docs/plans/reviews/dictation.md and findings to /home/ryanrobinson/dev/rust/apps/vox-forge/.claude/worktrees/wordlist/docs/plans/reviews/dictation.findings.json.
