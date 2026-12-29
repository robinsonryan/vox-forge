//! Personal dictionary management.
//!
//! Provides functions for adding, removing, importing, and exporting
//! custom terms. Terms are stored in the application configuration and
//! can be formatted for injection into LLM prompts so the model respects
//! domain-specific vocabulary.

use std::ops::Range;
use std::path::Path;

use crate::config::Config;
use crate::error::{Error, Result};

/// Add a term to the personal dictionary.
///
/// Returns an error if the term is empty or already exists.
pub fn add_term(config: &mut Config, term: &str) -> Result<()> {
    let term = term.trim().to_string();
    if term.is_empty() {
        return Err(Error::Dictionary("Term cannot be empty".to_string()));
    }
    if config.dictionary.custom_terms.contains(&term) {
        return Err(Error::Dictionary(format!("Term '{term}' already exists")));
    }
    config.dictionary.custom_terms.push(term);
    Ok(())
}

/// Remove a term from the personal dictionary.
///
/// Returns an error if the term is not found.
pub fn remove_term(config: &mut Config, term: &str) -> Result<()> {
    let term = term.trim();
    let pos = config
        .dictionary
        .custom_terms
        .iter()
        .position(|t| t == term)
        .ok_or_else(|| Error::Dictionary(format!("Term '{term}' not found")))?;
    config.dictionary.custom_terms.remove(pos);
    Ok(())
}

/// List all terms in the personal dictionary.
pub fn list_terms(config: &Config) -> &[String] {
    &config.dictionary.custom_terms
}

/// Format terms for injection into an LLM prompt.
///
/// Returns `"(none configured)"` when the dictionary is empty, otherwise
/// returns a comma-separated list of all terms.
#[allow(dead_code)]
pub fn format_terms_for_prompt(config: &Config) -> String {
    if config.dictionary.custom_terms.is_empty() {
        "(none configured)".to_string()
    } else {
        config.dictionary.custom_terms.join(", ")
    }
}

/// Most words a speech engine may split one term into.
const MAX_RUN_WORDS: usize = 4;

/// Rewrite words in a transcript that are a dictionary term spelled differently.
///
/// A run of up to four words that equals a term once case, spaces and hyphens
/// are ignored becomes the term ("CC stake" -> `CCStake`). Other punctuation
/// inside the run must occur in the term too, so "it's" never becomes `ITS`.
/// A single word is changed only if it has a capital after its first letter or
/// a hyphen the term lacks, so "sift" and "x-ray" stay as they are when "Sift"
/// and "X-Ray" are terms.
pub fn apply_terms(text: &str, terms: &[String]) -> String {
    let terms: Vec<(String, &str)> = terms
        .iter()
        .map(|term| (normalise(term), term.trim()))
        .filter(|(key, _)| !key.is_empty())
        .collect();
    let words = word_ranges(text);

    let mut result = String::with_capacity(text.len());
    let mut copied = 0;
    let mut i = 0;
    while i < words.len() {
        let longest = MAX_RUN_WORDS.min(words.len() - i);
        let found = (1..=longest)
            .rev()
            .find_map(|n| match_run(text, &words[i..i + n], &terms).map(|m| (n, m)));
        if let Some((n, (range, term))) = found {
            result.push_str(&text[copied..range.start]);
            result.push_str(term);
            copied = range.end;
            i += n;
        } else {
            i += 1;
        }
    }
    result.push_str(&text[copied..]);
    result
}

/// Find the term a run of words stands for, and the part of `text` it replaces.
fn match_run<'a>(
    text: &str,
    run: &[Range<usize>],
    terms: &[(String, &'a str)],
) -> Option<(Range<usize>, &'a str)> {
    let first = &text[run.first()?.clone()];
    let last_range = run.last()?;
    let last = &text[last_range.clone()];
    let span = &text[run.first()?.start..last_range.end];

    if span.contains('\n') || core(first).is_empty() || core(last).is_empty() {
        return None;
    }

    let heard = core(span);
    // One word without inner capitals may be an ordinary word: a hyphen is then
    // the only spelling difference that marks it as a term.
    let is_plain = run.len() == 1 && !heard.chars().skip(1).any(char::is_uppercase);
    if is_plain && !heard.contains('-') {
        return None;
    }

    let key = normalise(heard);
    let mut candidates = terms
        .iter()
        .filter(|(k, t)| *k == key && !drops_punctuation(heard, t))
        .filter(|(_, t)| !(is_plain && heard.to_lowercase() == core(t).to_lowercase()))
        .map(|(_, t)| *t);
    let term = candidates
        .clone()
        .find(|t| core(t) == heard)
        .or_else(|| candidates.next())?;

    // Punctuation the term itself starts or ends with ("C#") may already be there.
    let (span_lead, span_trail) = edges(span);
    let (term_lead, term_trail) = edges(term);
    let mut start = run.first()?.start + span_lead.len();
    let mut end = last_range.end - span_trail.len();
    if span_lead.ends_with(term_lead) {
        start -= term_lead.len();
    }
    if span_trail.starts_with(term_trail) {
        end += term_trail.len();
    }
    Some((start..end, term))
}

/// Byte ranges of the whitespace-separated words in `text`.
pub(crate) fn word_ranges(text: &str) -> Vec<Range<usize>> {
    let mut words = Vec::new();
    let mut start = None;
    for (i, c) in text.char_indices() {
        if c.is_whitespace() {
            words.extend(start.take().map(|s| s..i));
        } else if start.is_none() {
            start = Some(i);
        }
    }
    words.extend(start.map(|s| s..text.len()));
    words
}

/// Lowercase letters and digits only.
pub(crate) fn normalise(text: &str) -> String {
    text.chars()
        .filter(|c| c.is_alphanumeric())
        .flat_map(char::to_lowercase)
        .collect()
}

/// `text` without its leading and trailing punctuation.
pub(crate) fn core(text: &str) -> &str {
    text.trim_matches(|c: char| !c.is_alphanumeric())
}

/// The leading and trailing punctuation of `text`.
fn edges(text: &str) -> (&str, &str) {
    let lead = text.len()
        - text
            .trim_start_matches(|c: char| !c.is_alphanumeric())
            .len();
    let trail = text.trim_end_matches(|c: char| !c.is_alphanumeric()).len();
    (&text[..lead], &text[trail..])
}

/// Whether replacing `heard` with `term` would lose punctuation other than a hyphen.
///
/// A mark before a space usually ends a clause, so the term must have it before
/// a space too: "next. JS" is not `Next.js`, but "st. Mary" is `St. Mary`.
fn drops_punctuation(heard: &str, term: &str) -> bool {
    let mut chars = heard.chars().peekable();
    while let Some(c) = chars.next() {
        if c.is_alphanumeric() || c.is_whitespace() || c == '-' {
            continue;
        }
        let kept = if chars.peek().is_some_and(|next| next.is_whitespace()) {
            term.contains(&format!("{c} "))
        } else {
            term.contains(c)
        };
        if !kept {
            return true;
        }
    }
    false
}

/// Import terms from a newline-delimited text file.
///
/// Blank lines, `#` comments, duplicates and a byte-order mark are skipped. A `#` starts a
/// comment only at the start of a line or after a space, so `C#` is a term.
/// Returns the number of new terms that were added.
pub fn import_from_file(config: &mut Config, path: &Path) -> Result<usize> {
    let content = std::fs::read_to_string(path)?;
    let content = content.strip_prefix('\u{feff}').unwrap_or(&content);
    let mut count = 0;
    for line in content.lines() {
        let term = without_comment(line).trim().to_string();
        if !term.is_empty() && !config.dictionary.custom_terms.contains(&term) {
            config.dictionary.custom_terms.push(term);
            count += 1;
        }
    }
    Ok(count)
}

/// The part of an import line before its `#` comment.
fn without_comment(line: &str) -> &str {
    let comment = line
        .char_indices()
        .find(|&(i, c)| c == '#' && !line[..i].ends_with(|p: char| !p.is_whitespace()));
    comment.map_or(line, |(i, _)| &line[..i])
}

/// Export terms to a newline-delimited text file.
#[allow(dead_code)]
pub fn export_to_file(config: &Config, path: &Path) -> Result<()> {
    let content = config.dictionary.custom_terms.join("\n");
    std::fs::write(path, content)?;
    Ok(())
}

// ─── Tests ───────────────────────────────────────────────────────────

#[cfg(test)]
mod tests {
    use super::*;

    fn empty_config() -> Config {
        Config::default()
    }

    // ── add_term ─────────────────────────────────────────────────────

    #[test]
    fn add_term_normal() {
        let mut config = empty_config();
        add_term(&mut config, "Kubernetes").expect("should succeed");
        assert_eq!(config.dictionary.custom_terms, vec!["Kubernetes"]);
    }

    #[test]
    fn add_term_trims_whitespace() {
        let mut config = empty_config();
        add_term(&mut config, "  gRPC  ").expect("should succeed");
        assert_eq!(config.dictionary.custom_terms, vec!["gRPC"]);
    }

    #[test]
    fn add_term_duplicate_errors() {
        let mut config = empty_config();
        add_term(&mut config, "Rust").expect("first add");
        let err = add_term(&mut config, "Rust").expect_err("duplicate");
        assert!(err.to_string().contains("already exists"));
    }

    #[test]
    fn add_term_empty_errors() {
        let mut config = empty_config();
        let err = add_term(&mut config, "").expect_err("empty term");
        assert!(err.to_string().contains("cannot be empty"));
    }

    #[test]
    fn add_term_whitespace_only_errors() {
        let mut config = empty_config();
        let err = add_term(&mut config, "   ").expect_err("whitespace only");
        assert!(err.to_string().contains("cannot be empty"));
    }

    // ── remove_term ──────────────────────────────────────────────────

    #[test]
    fn remove_term_normal() {
        let mut config = empty_config();
        config.dictionary.custom_terms = vec!["Alpha".to_string(), "Beta".to_string()];
        remove_term(&mut config, "Alpha").expect("should succeed");
        assert_eq!(config.dictionary.custom_terms, vec!["Beta"]);
    }

    #[test]
    fn remove_term_not_found_errors() {
        let mut config = empty_config();
        let err = remove_term(&mut config, "missing").expect_err("not found");
        assert!(err.to_string().contains("not found"));
    }

    // ── list_terms ───────────────────────────────────────────────────

    #[test]
    fn list_terms_empty() {
        let config = empty_config();
        assert_eq!(list_terms(&config), Vec::<String>::new());
    }

    #[test]
    fn list_terms_returns_all() {
        let mut config = empty_config();
        config.dictionary.custom_terms = vec!["A".to_string(), "B".to_string(), "C".to_string()];
        assert_eq!(list_terms(&config), &["A", "B", "C"]);
    }

    // ── format_terms_for_prompt ──────────────────────────────────────

    #[test]
    fn format_terms_empty() {
        let config = empty_config();
        assert_eq!(format_terms_for_prompt(&config), "(none configured)");
    }

    #[test]
    fn format_terms_with_entries() {
        let mut config = empty_config();
        config.dictionary.custom_terms = vec![
            "Kubernetes".to_string(),
            "gRPC".to_string(),
            "NATS".to_string(),
        ];
        assert_eq!(format_terms_for_prompt(&config), "Kubernetes, gRPC, NATS");
    }

    // ── import / export roundtrip ────────────────────────────────────

    #[test]
    fn import_export_roundtrip() {
        let dir = tempfile::tempdir().expect("tempdir");
        let path = dir.path().join("terms.txt");

        // Export some terms
        let mut config = empty_config();
        config.dictionary.custom_terms = vec![
            "Anthropic".to_string(),
            "LangChain".to_string(),
            "tokio".to_string(),
        ];
        export_to_file(&config, &path).expect("export");

        // Import into a fresh config
        let mut fresh = empty_config();
        let count = import_from_file(&mut fresh, &path).expect("import");
        assert_eq!(count, 3);
        assert_eq!(
            fresh.dictionary.custom_terms,
            config.dictionary.custom_terms
        );
    }

    #[test]
    fn import_skips_blank_lines_and_duplicates() {
        let dir = tempfile::tempdir().expect("tempdir");
        let path = dir.path().join("terms.txt");
        std::fs::write(&path, "Alpha\n\nBeta\nAlpha\n  \nGamma\n").expect("write");

        let mut config = empty_config();
        let count = import_from_file(&mut config, &path).expect("import");
        assert_eq!(count, 3);
        assert_eq!(
            config.dictionary.custom_terms,
            vec!["Alpha", "Beta", "Gamma"]
        );
    }

    #[test]
    fn import_from_nonexistent_file_errors() {
        let mut config = empty_config();
        let result = import_from_file(&mut config, Path::new("/tmp/voxforge-no-such-file.txt"));
        assert!(result.is_err());
    }

    #[test]
    fn import_skips_comments() {
        let dir = tempfile::tempdir().expect("tempdir");
        let path = dir.path().join("words.txt");
        std::fs::write(
            &path,
            "# Names, one per line.\n\nPennywise\n  # Church\nward council  # two words\nC#\n",
        )
        .expect("write");

        let mut config = empty_config();
        let count = import_from_file(&mut config, &path).expect("import");
        assert_eq!(count, 3);
        assert_eq!(
            config.dictionary.custom_terms,
            vec!["Pennywise", "ward council", "C#"]
        );
    }

    #[test]
    fn import_ignores_a_leading_byte_order_mark() {
        let dir = tempfile::tempdir().expect("tempdir");
        for (content, expected) in [
            ("\u{feff}# Names\nAlpha\n", vec!["Alpha"]),
            ("\u{feff}Pennywise\nAlpha\n", vec!["Pennywise", "Alpha"]),
        ] {
            let path = dir.path().join("words.txt");
            std::fs::write(&path, content).expect("write");
            let mut config = empty_config();
            import_from_file(&mut config, &path).expect("import");
            assert_eq!(config.dictionary.custom_terms, expected);
        }
    }

    // ── apply_terms ──────────────────────────────────────────────────

    fn apply(text: &str, terms: &[&str]) -> String {
        let terms: Vec<String> = terms.iter().map(ToString::to_string).collect();
        apply_terms(text, &terms)
    }

    #[test]
    fn apply_terms_joins_split_words() {
        assert_eq!(apply("CC stake branch.", &["CCStake"]), "CCStake branch.");
        assert_eq!(apply("run D dev quality", &["ddev"]), "run ddev quality");
        assert_eq!(
            apply("open the gym box app", &["TheGymBox"]),
            "open TheGymBox app"
        );
        assert_eq!(apply("a w s s o", &["awsso"]), "a w s s o");
        assert_eq!(apply("a f w d", &["AFWD"]), "AFWD");
    }

    #[test]
    fn apply_terms_prefers_the_longest_run() {
        assert_eq!(
            apply("the harness dev tool", &["HARNESS", "harness-dev"]),
            "the harness-dev tool"
        );
    }

    #[test]
    fn apply_terms_changes_words_that_differ_in_punctuation() {
        assert_eq!(apply("Harness Dev", &["harness-dev"]), "harness-dev");
        assert_eq!(apply("HarnessDev", &["harness-dev"]), "harness-dev");
        assert_eq!(apply("harness-dev", &["HarnessDev"]), "HarnessDev");
    }

    #[test]
    fn apply_terms_leaves_ordinary_words_alone() {
        for text in [
            "sift through",
            "Sift through",
            "Helm app",
            "helm app",
            "- sift it",
        ] {
            assert_eq!(apply(text, &["SIFT", "HELM"]), text);
        }
        assert_eq!(apply("sift through", &["Sift", "Helm"]), "sift through");
        assert_eq!(apply("Helm app", &["Sift", "helm"]), "Helm app");
    }

    #[test]
    fn apply_terms_never_changes_a_plain_word_to_add_punctuation() {
        assert_eq!(apply("I am going", &["a.m."]), "I am going");
        assert_eq!(apply("tell us", &["U.S."]), "tell us");
        assert_eq!(apply("use harnessdev", &["harness-dev"]), "use harnessdev");
    }

    #[test]
    fn apply_terms_does_not_drop_punctuation_inside_the_heard_text() {
        for (text, term) in [
            ("I think it's fine", "ITS"),
            ("I think it\u{2019}s fine", "ITS"),
            ("IT'S fine", "ITS"),
            ("Robert's proposal", "Roberts"),
            ("tail,scale", "Tailscale"),
            ("tail.Scale", "Tailscale"),
            ("tail \u{2014} scale", "Tailscale"),
            ("\"tail\" Scale", "Tailscale"),
        ] {
            assert_eq!(apply(text, &[term]), text);
        }
    }

    #[test]
    fn apply_terms_matches_punctuation_the_term_has_too() {
        assert_eq!(apply("use Node.JS now", &["Node.js"]), "use Node.js now");
        assert_eq!(apply("ask O'BRIEN", &["OBrien", "O'Brien"]), "ask O'Brien");
        assert_eq!(apply("in st. Mary", &["St. Mary"]), "in St. Mary");
    }

    #[test]
    fn apply_terms_handles_non_ascii_text() {
        assert_eq!(
            apply(
                "\u{1f600} caf\u{e9} Rouge\u{2026} \u{6771}\u{4eac} D dev \u{1f680}",
                &["Caf\u{e9}Rouge", "ddev"]
            ),
            "\u{1f600} Caf\u{e9}Rouge\u{2026} \u{6771}\u{4eac} ddev \u{1f680}"
        );
        assert_eq!(
            apply("\u{201c}\u{c9}COLE\u{201d}", &["\u{c9}cole"]),
            "\u{201c}\u{c9}cole\u{201d}"
        );
        // Lowercasing this letter makes it longer in bytes.
        assert_eq!(
            apply("\u{130}\u{130} CC stake", &["CCStake"]),
            "\u{130}\u{130} CCStake"
        );
    }

    #[test]
    fn apply_terms_handles_a_large_transcript_and_list() {
        let mut terms: Vec<String> = (0..200).map(|i| format!("Term{i}Name")).collect();
        terms.push("CCStake".to_string());
        let text = "the CC stake caf\u{e9} branch, ".repeat(5_000);
        assert_eq!(
            apply_terms(&text, &terms),
            "the CCStake caf\u{e9} branch, ".repeat(5_000)
        );
    }

    #[test]
    fn apply_terms_fixes_odd_capitals_in_one_word() {
        assert_eq!(apply("SIFT", &["Sift"]), "Sift");
        assert_eq!(apply("TailScale?", &["Tailscale"]), "Tailscale?");
    }

    #[test]
    fn apply_terms_keeps_surrounding_punctuation() {
        assert_eq!(
            apply("(\"CC stake\"), then", &["CCStake"]),
            "(\"CCStake\"), then"
        );
    }

    #[test]
    fn apply_terms_does_not_cross_clause_marks() {
        for mark in ['.', ',', '?', '!', ';', ':'] {
            let text = format!("tail{mark} Scale");
            assert_eq!(apply(&text, &["Tailscale"]), text);
            let quoted = format!("\"tail{mark}\" Scale");
            assert_eq!(apply(&quoted, &["Tailscale"]), quoted);
        }
    }

    #[test]
    fn apply_terms_preserves_other_whitespace() {
        assert_eq!(
            apply("one\n\nCC  stake\ttwo  \n", &["CCStake"]),
            "one\n\nCCStake\ttwo  \n"
        );
        // A line break is never swallowed by a match.
        assert_eq!(apply("tail\nScale", &["Tailscale"]), "tail\nScale");
    }

    #[test]
    fn apply_terms_does_not_double_a_terms_own_punctuation() {
        assert_eq!(apply("C# and C++, ok", &["C#"]), "C# and C++, ok");
        assert_eq!(apply("the .Net, net", &[".NET"]), "the .Net, net");
        assert_eq!(apply("the .NeT, net", &[".NET"]), "the .NET, net");
        assert_eq!(apply("a vitamin C pill", &["C#"]), "a vitamin C pill");
    }

    #[test]
    fn apply_terms_keeps_a_word_already_spelled_as_some_term() {
        assert_eq!(apply("SIFT", &["Sift", "SIFT"]), "SIFT");
    }

    #[test]
    fn apply_terms_without_usable_terms_returns_text() {
        let text = " CC stake,\n -- done ";
        assert_eq!(apply(text, &[]), text);
        assert_eq!(apply(text, &["", "--"]), text);
        assert_eq!(apply("", &["Sift"]), "");
    }

    #[test]
    fn apply_terms_does_not_cross_a_sentence_end_for_a_dotted_term() {
        let terms = ["Next.js".to_string(), "St. Mary".to_string()];
        let text = "what comes next. JS frameworks";
        assert_eq!(apply_terms(text, &terms), text);
        assert_eq!(apply_terms("use Next.JS now", &terms), "use Next.js now");
        assert_eq!(
            apply_terms("at st. Mary today", &terms),
            "at St. Mary today"
        );
    }

    #[test]
    fn apply_terms_leaves_a_hyphenated_word_that_differs_only_in_case() {
        let terms = ["X-Ray", "follow-up", "Tailscale", "harness-dev"].map(String::from);
        for text in ["an x-ray today", "Follow-up is due"] {
            assert_eq!(apply_terms(text, &terms), text);
        }
        assert_eq!(apply_terms("tail-scale", &terms), "Tailscale");
        assert_eq!(apply_terms("on Harness-Dev", &terms), "on harness-dev");
    }
}
