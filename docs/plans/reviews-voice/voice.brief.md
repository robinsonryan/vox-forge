# Review brief: module "voice" (spoken slash commands and "slash paste")

Repository: Rust desktop dictation app. Review read-only the diff `git diff a482e29..7e1b29a -- src README.md` on branch
feature/voice-commands. Requirements: docs/plans/voice-slash-commands.md (rows S1-S15, Decisions).

Load-bearing invariants to prove or break:
1. Enter is pressed after a slash command only when the match is clear. A wrong or doubtful command, an ignored paste, or a failed
   step never gets Enter; `toggle --no-enter` still always wins. `clear`, `exit`, `quit`, `logout` only on an exact match.
2. Ordinary dictation is unchanged: text not starting with slash/splash/flash and without "slash paste" takes the same path and
   gives the same output as before.
3. Clipboard contents are never typed as keystrokes, sent to the LLM, logged or stored.
4. No dictated words are lost: arguments, text around pastes, marker loss, LLM timeout, delivery failure part-way.
5. The remote listing cannot run anything unintended, block the daemon or a dictation, or put unvalidated text into the list
   (source_host from config, output from ssh, cache file).

Project rules: cargo only; no unwrap() in production code; no blocking work on the async runtime beyond the existing output layer;
platform code only in src/platform; provider concrete types only in main.rs. Do not edit code or commit.
Tests: LIBCLANG_PATH=/usr/lib/llvm-18/lib harness gate -- cargo test <filter>, only what a finding needs (397 pass). No display,
microphone, wtype or wl-paste here. Light tier: post nothing to GitHub.
Write the review to /home/ryanrobinson/dev/rust/apps/vox-forge/.claude/worktrees/integration/docs/plans/reviews-voice/voice.md and findings to /home/ryanrobinson/dev/rust/apps/vox-forge/.claude/worktrees/integration/docs/plans/reviews-voice/voice.findings.json.
