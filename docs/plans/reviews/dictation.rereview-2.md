# Re-review, round 2: dictation

- Worktree: `.claude/worktrees/integration`, branch `feature/dictation-integration`, at `5942b3d` (no source change since `90ca192`)
- Fix diff: `git show 90ca192 -- src`
- Scope: findings 3, 13 and 14

**Verdict: 3 addressed, 0 not addressed, 1 new.** The new one is minor: it needs two spellings of the
same name in the word list.

## How this was checked

- Tests, through the gate: `cargo test -- apply_terms fallback leading_term transcribe_applies`
  gave 57 passed, 0 failed, 304 filtered out, exit 0. Log:
  `/home/ryanrobinson/output/harness/gate-logs/20261229T182058Z-cargo-test.log`.
- Everything marked "traced" below was worked out by reading the code. The brief allows only the gated
  tests, so there was no probe program, no fuzz run and no removal check this round. Finding 15 is traced,
  not run.

## The listed findings

| # | Result | Where | What shows it |
|---|---|---|---|
| 3 | addressed | `src/format/fallback.rs:59-66` | Test `fallback_keeps_a_leading_term_of_several_words`: "gRPC gateway is down" keeps its lowercase g. `leading_term_keeps_its_lowercase_spelling` still passes, so "ddevs" and "ddev-like" are still capitalised. Traced: "ddev's config broke" leaves "'s config broke" after the term, which starts with neither a letter, a digit nor a hyphen, so "ddev" stays lowercase. No test pins the possessive. |
| 13 | addressed | `src/dictionary.rs:192-208`, used at `:128` | Test `apply_terms_does_not_cross_a_sentence_end_for_a_dotted_term`: "what comes next. JS frameworks" + `Next.js` is unchanged, "Next.JS" is still corrected, "st. Mary" still becomes `St. Mary`. Traced: "Restart the node. JS errors" + `Node.js` is blocked the same way, because the term has no full stop followed by a space. |
| 14 | addressed | `src/dictionary.rs:120`, `:129` | Test `apply_terms_leaves_a_hyphenated_word_that_differs_only_in_case`: "x-ray" + `X-Ray` and "Follow-up" + `follow-up` are unchanged; "tail-scale" still becomes `Tailscale`. Traced: "follow-up" + `Follow-Up` and "Harness-dev" + `harness-dev` take the same path. The fix brought finding 15. |

## New breakage in the fix diff

### 15. MINOR: a hyphenated word already spelled as a term is rewritten to another term

- `src/dictionary.rs:129`; scope: module
- **Defect.** The new filter removes every term that equals the heard word apart from case, including one
  that equals it exactly. The "already spelled as some term" check at `:133` then no longer sees that
  term, and `:134` picks another term with the same letters.
- **Scenario.** The list has both `VoxForge` (the product) and `vox-forge` (the repository). The speech
  engine writes "open the vox-forge folder"; the output is "open the VoxForge folder". The same happens
  with `HarnessDev` and `harness-dev`. The order of the list does not matter.
- **Evidence** (traced):
  1. "vox-forge" is one word with no capital after its first letter, so `is_plain` is true (`:120`); it
     has a hyphen, so it is not returned early (`:121`).
  2. Both terms have the key "voxforge" and pass `:128`.
  3. `:129` removes `vox-forge`, because it equals the heard word. `VoxForge` stays, because "voxforge"
     differs from "vox-forge".
  4. `:133` finds no exact match, so `:134` returns `VoxForge`.

  The code before the fix (`2d22e9a`) had no such filter, so `:133` found `vox-forge` and the text kept
  its spelling. `apply_terms_keeps_a_word_already_spelled_as_some_term` (`:579`) promises this behaviour
  but only tests "SIFT", which has inner capitals and so skips the filter.
- **Direction.** Look for an exact match among all candidates before leaving out the ones that differ only
  in case, and add a hyphenated pair to that test.

## The invariant after the fix

**No text lost: holds (traced).**

- The fix only makes matching stricter. The new `drops_punctuation` refuses everything the old one did,
  since a term with the mark before a space also has the mark; the filter at `:129` only removes candidates.
- Every replacement still needs the same letters and digits in the same order (`*k == key`, `:128`), and
  text without a match is copied unchanged. The replaced range is computed as before.
- In finding 15 the hyphen and the chosen spelling change, but no letters are lost.

**Safe on non-ASCII input: holds.** The diff adds no byte indexing: it walks characters, and
`strip_prefix` cuts only at character boundaries. `apply_terms_handles_non_ascii_text` passes. The
400,000-text fuzz run from round 1 was not repeated.

## Set aside

1. "U. S." is no longer joined to `U.S.`, nor "Node. JS" to `Node.js`. Out of scope: it is the direct cost
   of fix 13, and the code before the first review did not join them either.
2. A lowercase term followed directly by a mark now keeps a dictation's first letter lowercase even when
   it is part of a longer word: with `node` in the list, "node.js is great" stays lowercase in raw mode.
   Out of scope: it follows from the possessive rule round 1 asked for, and only the first letter changes.
3. The plan row about punctuation around a match (W4) still names `ends_clause`, which no longer exists.
   Out of scope: documentation, already noted in round 1.
4. Finding 3's entry in the findings file still has round 1's "not addressed" text as its `reason`, beside
   the outcome "fixed". Out of scope: left untouched, as earlier entries belong to the orchestrator.
5. Joined ordinary words that spell a term, and "harnessdev" and "nodejs" left alone: accepted in the
   brief, not judged.
