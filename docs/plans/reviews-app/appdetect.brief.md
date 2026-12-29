# Review brief: module "appdetect" (focused-app detection on COSMIC, paste keys per app)

Repository: Rust desktop dictation app. Review read-only in /home/ryanrobinson/dev/rust/apps/vox-forge/.claude/worktrees/review (detached checkout of feature/app-detection):
`git diff 3a67120..194c8ac`. Requirements: rows A1-A8, N1, N2 and the rulings in docs/plans/app-detection.md.

Load-bearing invariants:
1. The window title never reaches the cleanup LLM, in any mode or through any other field, log line sent out, or prompt variable.
2. "slash paste" and the clipboard path press the terminal shortcut in terminals and when the app is unknown, and the other
   shortcut only when a non-terminal app is positively known. The look-up happens right before the keys.
3. Ordinary dictation into com.mitchellh.ghostty and com.system76.CosmicTerm is typed with auto-enter exactly as before.
4. The background thread cannot panic the daemon, spin, leak protocol objects or memory as windows open and close, block a query, or
   leave a stale focused app after the connection is lost. Malformed or unexpected events are survived.
5. Existing config files load unchanged. The daemon starts and dictates on X11, Sway, Hyprland, and without a compositor.

Project rules: cargo only; no unwrap() in production code; OS code only in src/platform and src/context; no blocking work on the async
runtime beyond the existing output layer; Cargo.lock only via cargo. No GPL code. Do not edit code or commit. Never press real keys,
contact no other machine, never use pkill.
Tests: LIBCLANG_PATH=/usr/lib/llvm-18/lib harness gate -- cargo test <filter>. Scratch builds go in a new directory under
/tmp/claude-1000/s/134541153340/scratchpad. No compositor exists on this machine.
The fable reviewer writes /home/ryanrobinson/dev/rust/apps/vox-forge/.claude/worktrees/pastefix/docs/plans/reviews-app/appdetect.md and /home/ryanrobinson/dev/rust/apps/vox-forge/.claude/worktrees/pastefix/docs/plans/reviews-app/appdetect.findings.json.
