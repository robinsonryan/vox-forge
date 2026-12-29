//! Spoken slash commands ("slash code review") and "slash paste".
//!
//! Pure text handling: a transcript goes in, and the command, the text to clean
//! up and the pieces to type come out. The known names live in [`list`].

pub mod list;

use std::cmp::Reverse;

use crate::dictionary::{core, normalise, word_ranges};
use crate::format::fallback::starts_with_term;
use crate::output::Segment;
use list::KnownCommand;

/// Stands for the clipboard in text that is cleaned up or logged. Never typed.
pub const PASTE_MARKER: &str = "[[PASTE]]";

/// What the speech engine sometimes writes for "slash". It counts only when the
/// whole dictation is "splash" and a command, because it is also a plain word.
const MISHEARD_SLASH: &str = "splash";

/// Sounds before "slash" that are not words; `""` is punctuation on its own.
const FILLERS: [&str; 3] = ["um", "uh", ""];

/// Commands that end a session or lose its context. They must be heard exactly,
/// after a real "slash"; a near-miss of one becomes no command at all.
const EXACT_ONLY: [&str; 4] = ["clear", "exit", "quit", "logout"];

/// Words the speech engine writes for a letter name, and what they stand for.
const SOUND_ALIKES: [(&str, &str); 3] = [("q", "queue"), ("cue", "queue"), ("que", "queue")];

/// Most words that are joined to find one command name.
const MAX_NAME_WORDS: usize = 4;

/// Arguments up to this many words are typed as heard.
const MAX_SHORT_ARGUMENTS: usize = 3;

/// Similarity (percent) a misspelled name needs to count as that command.
const CLEAR_PERCENT: usize = 85;

/// Lead (percent) it needs over the next best name.
const CLEAR_LEAD_PERCENT: usize = 10;

/// Similarity (percent) a name needs to be typed, without Enter, as a guess.
const GUESS_PERCENT: usize = 75;

/// A transcript split into its slash command and the rest.
#[derive(Debug, PartialEq, Eq)]
pub struct Spoken {
    /// `None` for ordinary text.
    pub command: Option<SpokenCommand>,
    /// The text after the command, with [`PASTE_MARKER`] for each "slash paste".
    pub text: String,
}

#[derive(Debug, PartialEq, Eq)]
pub struct SpokenCommand {
    /// Name without the slash. Empty when only "slash" was heard.
    pub name: String,
    /// Whether the match is certain enough to press Enter.
    pub is_clear: bool,
}

impl Spoken {
    /// A transcript in which nothing is a command.
    pub fn ordinary(text: String) -> Self {
        Self {
            command: None,
            text,
        }
    }

    pub fn is_ordinary(&self) -> bool {
        self.command.is_none() && !self.text.contains(PASTE_MARKER)
    }

    /// The text when it must not go to the LLM: a command's arguments of up to
    /// three words, or nothing but clipboard spots (the LLM answers that there
    /// is no content).
    pub fn text_as_heard(&self, terms: &[String]) -> Option<String> {
        let has_words = self
            .text
            .replace(PASTE_MARKER, "")
            .contains(char::is_alphanumeric);
        if self.command.is_some() {
            let is_short = self.text.split_whitespace().count() <= MAX_SHORT_ARGUMENTS;
            return (is_short || !has_words).then(|| {
                let text = self.text.trim_end_matches('.');
                without_sentence_capital(text, terms)
            });
        }
        (!has_words && !self.is_ordinary()).then(|| self.text.clone())
    }

    /// The whole line to deliver, given the cleaned-up `text`.
    ///
    /// A command or a paste is always typed, so it stays on one line: a typed
    /// line break presses Enter. Ordinary text is left as it is.
    pub fn line(&self, text: &str) -> String {
        if self.is_ordinary() {
            return text.to_string();
        }
        let text = text.split_whitespace().collect::<Vec<_>>().join(" ");
        match &self.command {
            Some(command) => format!("/{} {text}", command.name).trim_end().to_string(),
            None => text,
        }
    }
}

/// Find the slash command and the clipboard spots in a transcript. Without
/// either, the text is the transcript, unchanged.
pub fn parse(transcript: &str, known: &[KnownCommand]) -> Spoken {
    let spoken = parse_from_slash(after_fillers(transcript), known);
    if spoken.is_ordinary() {
        Spoken::ordinary(transcript.to_string())
    } else {
        spoken
    }
}

/// The transcript from "slash" on when only fillers come before it, otherwise
/// all of it.
fn after_fillers(transcript: &str) -> &str {
    word_ranges(transcript)
        .into_iter()
        .map(|range| (range.start, normalise(&transcript[range])))
        .find(|(_, word)| !FILLERS.contains(&word.as_str()))
        .filter(|(_, word)| word == "slash" || word == MISHEARD_SLASH)
        .map_or(transcript, |(start, _)| &transcript[start..])
}

fn parse_from_slash(transcript: &str, known: &[KnownCommand]) -> Spoken {
    let text = mark_pastes(transcript);
    let words = word_ranges(&text);
    let first = words.first().map_or("", |range| &text[range.clone()]);
    let first = normalise(first);
    if first != "slash" && first != MISHEARD_SLASH {
        return Spoken::ordinary(text);
    }

    let candidates: Vec<&str> = words[1..]
        .iter()
        .map(|range| &text[range.clone()])
        .take_while(|word| !word.contains(PASTE_MARKER))
        .take(MAX_NAME_WORDS)
        .collect();
    let exact = exact_match(&candidates, known);
    let found = if first == MISHEARD_SLASH {
        exact.filter(|(command, used)| *used == words.len() - 1 && !is_exact_only(&command.name))
    } else {
        exact
            .or_else(|| near_match(&candidates, known))
            .or_else(|| Some(as_heard(&candidates)))
    };
    let Some((command, used)) = found else {
        return Spoken::ordinary(text);
    };
    Spoken {
        command: Some(command),
        text: text[words[used].end..].trim().to_string(),
    }
}

/// Replace each "slash paste" with the marker, keeping the punctuation around it.
fn mark_pastes(transcript: &str) -> String {
    let words = word_ranges(transcript);
    let mut result = String::with_capacity(transcript.len());
    let mut copied = 0;
    for pair in words.windows(2) {
        let (slash, paste) = (&transcript[pair[0].clone()], &transcript[pair[1].clone()]);
        let heard = normalise(slash);
        let is_slash = heard == "slash" || (words.len() == 2 && heard == MISHEARD_SLASH);
        if !is_slash || normalise(paste) != "paste" {
            continue;
        }
        let lead = slash.len()
            - slash
                .trim_start_matches(|c: char| !c.is_alphanumeric())
                .len();
        let trail = paste.trim_end_matches(|c: char| !c.is_alphanumeric()).len();
        result.push_str(&transcript[copied..pair[0].start + lead]);
        result.push_str(PASTE_MARKER);
        copied = pair[1].start + trail;
    }
    result.push_str(&transcript[copied..]);
    result
}

/// The words joined into one key per run length, longest first.
fn runs(words: &[String]) -> impl Iterator<Item = (usize, String)> {
    (1..=words.len())
        .rev()
        .map(|used| (used, words[..used].concat()))
        .filter(|(_, key)| !key.is_empty())
}

/// The command the words spell, ignoring case, spaces and punctuation, and the
/// number of words it takes.
fn exact_match(words: &[&str], known: &[KnownCommand]) -> Option<(SpokenCommand, usize)> {
    let words: Vec<String> = words.iter().map(|word| normalise(word)).collect();
    match_keys(&words, known)
}

fn match_keys(words: &[String], known: &[KnownCommand]) -> Option<(SpokenCommand, usize)> {
    runs(words).find_map(|(used, key)| {
        let command = known.iter().find(|c| normalise(&c.name) == key)?;
        Some((clear_command(&command.name), used))
    })
}

fn is_exact_only(name: &str) -> bool {
    EXACT_ONLY.contains(&normalise(name).as_str())
}

fn clear_command(name: &str) -> SpokenCommand {
    SpokenCommand {
        name: name.to_string(),
        is_clear: true,
    }
}

/// The command the words nearly spell, or a guess that must not be entered.
/// `None` when no name is close, or when an exact-only one is.
fn near_match(words: &[&str], known: &[KnownCommand]) -> Option<(SpokenCommand, usize)> {
    let words: Vec<String> = words.iter().map(|word| normalise(word)).collect();
    let sounded: Vec<String> = words
        .iter()
        .map(|word| {
            SOUND_ALIKES
                .iter()
                .find(|(heard, _)| heard == word)
                .map_or_else(|| word.clone(), |(_, meant)| (*meant).to_string())
        })
        .collect();
    if let Some(found) = match_keys(&sounded, known) {
        return Some(found);
    }

    // Best run per name; the shorter run on a tie, so arguments stay arguments.
    let mut scored: Vec<(usize, Reverse<usize>, &str)> = known
        .iter()
        .filter_map(|command| {
            let key = normalise(&command.name);
            runs(&words)
                .map(|(used, heard)| (similarity(&heard, &key), Reverse(used)))
                .max()
                .map(|(score, used)| (score, used, command.name.as_str()))
        })
        .collect();
    scored.sort_by_key(|&(score, used, _)| Reverse((score, used)));

    scored.retain(|&(score, ..)| score >= GUESS_PERCENT);
    if scored.iter().any(|(.., name)| is_exact_only(name)) {
        return None;
    }
    let &(score, Reverse(used), name) = scored.first()?;
    let next_best = scored.get(1).map_or(0, |(score, ..)| *score);
    let command = SpokenCommand {
        name: name.to_string(),
        is_clear: score >= CLEAR_PERCENT && score >= next_best + CLEAR_LEAD_PERCENT,
    };
    Some((command, used))
}

/// The first word as the command name, when no known name is close.
fn as_heard(words: &[&str]) -> (SpokenCommand, usize) {
    let first = words.iter().position(|word| !core(word).is_empty());
    let command = SpokenCommand {
        name: first.map_or_else(String::new, |i| core(words[i]).to_lowercase()),
        is_clear: false,
    };
    (command, first.map_or(0, |i| i + 1))
}

/// How alike two keys are, in percent of the longer one.
fn similarity(a: &str, b: &str) -> usize {
    let longest = a.chars().count().max(b.chars().count());
    if longest == 0 {
        return 0;
    }
    100 * (longest - edit_distance(a, b)) / longest
}

/// Letters to insert, delete or replace to turn `a` into `b` (Levenshtein).
fn edit_distance(a: &str, b: &str) -> usize {
    let b: Vec<char> = b.chars().collect();
    let mut row: Vec<usize> = (0..=b.len()).collect();
    for (i, from) in a.chars().enumerate() {
        let mut diagonal = row[0];
        row[0] = i + 1;
        for (j, to) in b.iter().enumerate() {
            let replaced = diagonal + usize::from(from != *to);
            diagonal = row[j + 1];
            row[j + 1] = replaced.min(diagonal + 1).min(row[j] + 1);
        }
    }
    row[b.len()]
}

/// Lowercase a first word that has a capital only because it starts the text.
fn without_sentence_capital(text: &str, terms: &[String]) -> String {
    let first = text.split_whitespace().next().unwrap_or_default();
    let is_pronoun = first == "I" || first.starts_with("I'");
    let has_inner_capital = first.chars().skip(1).any(char::is_uppercase);
    if is_pronoun || has_inner_capital || starts_with_term(text, terms) {
        return text.to_string();
    }
    let mut chars = text.chars();
    chars.next().map_or_else(String::new, |c| {
        c.to_lowercase().chain(chars.as_str().chars()).collect()
    })
}

/// Split text at its markers into what to type and where to paste.
///
/// A comma or full stop right after a marker belongs to the spoken "slash
/// paste", and would change a pasted path or link, so it is dropped.
pub fn segments(text: &str) -> Vec<Segment> {
    let mut segments = Vec::new();
    for (i, part) in text.split(PASTE_MARKER).enumerate() {
        let mut part = part;
        if i > 0 {
            segments.push(Segment::Paste);
            let rest = part.trim_start_matches([',', '.']);
            if rest.is_empty() || rest.starts_with(char::is_whitespace) {
                part = rest;
            }
        }
        if !part.is_empty() {
            segments.push(Segment::Text(part.to_string()));
        }
    }
    segments
}

/// The same text with the clipboard spots left out.
pub fn without_pastes(segments: &[Segment]) -> Vec<Segment> {
    let mut text = String::new();
    for segment in segments {
        if let Segment::Text(part) = segment {
            if text.is_empty() || text.ends_with(char::is_whitespace) {
                text.push_str(part.trim_start());
            } else {
                text.push_str(part);
            }
        }
    }
    let text = text.trim_end();
    if text.is_empty() {
        Vec::new()
    } else {
        vec![Segment::Text(text.to_string())]
    }
}

#[cfg(test)]
mod tests {
    use super::list::Source;
    use super::*;

    fn known(names: &[&str]) -> Vec<KnownCommand> {
        names
            .iter()
            .map(|name| KnownCommand {
                name: (*name).to_string(),
                source: Source::BuiltIn,
            })
            .collect()
    }

    /// The built-in names plus the skills used in the recorded clips.
    fn all_known() -> Vec<KnownCommand> {
        let mut names = list::BUILT_IN.to_vec();
        names.extend([
            "talk",
            "wait-what",
            "details",
            "queue",
            "handoff",
            "brainstorm",
            "taildrop",
            "spec",
            "print",
            "status-harness",
        ]);
        known(&names)
    }

    fn heard(transcript: &str) -> Spoken {
        parse(transcript, &all_known())
    }

    fn command(name: &str, is_clear: bool, text: &str) -> Spoken {
        Spoken {
            command: Some(SpokenCommand {
                name: name.to_string(),
                is_clear,
            }),
            text: text.to_string(),
        }
    }

    fn text(text: &str) -> Segment {
        Segment::Text(text.to_string())
    }

    #[test]
    fn recorded_clips_become_their_commands() {
        for (transcript, name, rest) in [
            ("Slash talk.", "talk", ""),
            ("Slash Wait, what?", "wait-what", ""),
            ("Splash details.", "details", ""),
            ("Slash compact.", "compact", ""),
            ("Slash code review high.", "code-review", "high."),
            (
                "Slash Q, add, Fix the login page.",
                "queue",
                "add, Fix the login page.",
            ),
            ("Slash hand off.", "handoff", ""),
            (
                "slash brainstorm how the calendar should work.",
                "brainstorm",
                "how the calendar should work.",
            ),
            ("Slash tail drop file.", "taildrop", "file."),
            (
                "Slash spec the new calendar feature.",
                "spec",
                "the new calendar feature.",
            ),
            (
                "Slash loop five minutes, check the deploy.",
                "loop",
                "five minutes, check the deploy.",
            ),
        ] {
            assert_eq!(heard(transcript), command(name, true, rest), "{transcript}");
        }
    }

    #[test]
    fn slash_inside_a_sentence_is_ordinary_text() {
        for transcript in [
            "We need to slash the price and talk to the vendor.",
            "The date or slash time field is wrong, so check the details.",
            "",
        ] {
            let spoken = heard(transcript);
            assert_eq!(spoken, Spoken::ordinary(transcript.to_string()));
            assert!(spoken.is_ordinary());
        }
    }

    #[test]
    fn splash_counts_only_when_the_whole_dictation_is_a_command() {
        for (transcript, name) in [
            ("Splash hand off", "handoff"),
            ("Splash status harness.", "status-harness"),
            ("Um, splash details.", "details"),
        ] {
            assert_eq!(heard(transcript), command(name, true, ""), "{transcript}");
        }
        for transcript in [
            "Splash details high.",
            "Splash detail.",
            "Splash cue the music.",
            "Splash.",
            "Um, splash of water.",
            "Splash memory is cheap.",
            "Splash clear.",
            "Splash exit.",
            "Splash quit",
            "Splash log out.",
            "Splash clear water on it.",
            "Splash paste on the wall.",
            "Flash.",
            "Flash details.",
            "Flash paste.",
            "Flash sales are up",
            "Flash memory is cheaper than it used to be.",
            "Flash exit signs are required by code.",
        ] {
            assert_eq!(
                heard(transcript),
                Spoken::ordinary(transcript.to_string()),
                "{transcript}"
            );
        }
        assert_eq!(
            heard("Splash details slash paste"),
            Spoken::ordinary("Splash details [[PASTE]]".to_string())
        );
    }

    #[test]
    fn fillers_before_slash_are_skipped() {
        for transcript in [
            "Um, slash compact.",
            "uh slash compact",
            "Um... uh, Slash compact.",
            "Um – slash compact.",
        ] {
            assert_eq!(
                heard(transcript),
                command("compact", true, ""),
                "{transcript}"
            );
        }
        for transcript in ["Um, slash paste.", "Uh, splash paste."] {
            assert_eq!(
                heard(transcript),
                Spoken::ordinary("[[PASTE]].".to_string()),
                "{transcript}"
            );
        }
        for transcript in [
            "Um, we need to slash the price.",
            "Uh huh, slash compact.",
            "Um.",
        ] {
            assert_eq!(
                heard(transcript),
                Spoken::ordinary(transcript.to_string()),
                "{transcript}"
            );
        }
    }

    #[test]
    fn longest_name_wins() {
        assert_eq!(
            heard("slash status harness now"),
            command("status-harness", true, "now")
        );
        assert_eq!(heard("slash status now"), command("status", true, "now"));
    }

    #[test]
    fn sound_alikes_and_close_spellings_are_clear() {
        for (transcript, name) in [
            ("Slash cue", "queue"),
            ("Slash hand of", "handoff"),
            ("Slash detail", "details"),
            ("Slash coda review", "code-review"),
        ] {
            assert_eq!(heard(transcript), command(name, true, ""), "{transcript}");
        }
    }

    #[test]
    fn a_close_runner_up_makes_the_match_unclear() {
        let known = known(&["deploy-app1", "deploy-app2"]);
        assert_eq!(
            parse("slash deploy app", &known),
            command("deploy-app1", false, "")
        );
    }

    #[test]
    fn exact_only_commands_have_no_near_misses() {
        for (transcript, name) in [
            ("slash clear", "clear"),
            ("Slash Clear.", "clear"),
            ("slash log out", "logout"),
            ("slash exit", "exit"),
            ("slash quit", "quit"),
        ] {
            assert_eq!(heard(transcript), command(name, true, ""), "{transcript}");
        }
        for (transcript, name, rest) in [
            ("slash clean", "clean", ""),
            ("slash clears", "clears", ""),
            ("slash clearly", "clearly", ""),
            ("slash exits", "exits", ""),
            ("slash quite", "quite", ""),
            ("slash logouts", "logouts", ""),
            ("Slash logs out", "logs", "out"),
        ] {
            assert_eq!(
                heard(transcript),
                command(name, false, rest),
                "{transcript}"
            );
        }
        // "clean" is close to "clear", so the closer "cleans" is not used either.
        assert_eq!(
            parse("slash clean", &known(&["clear", "cleans"])),
            command("clean", false, "")
        );
    }

    #[test]
    fn unknown_command_is_guessed_or_kept_but_never_clear() {
        for (transcript, name, rest) in [
            ("Slash costs by half.", "cost", "by half."),
            ("Slash rename this session", "rename", "this session"),
            ("Slash hello there", "hello", "there"),
            ("Slash moral support", "moral", "support"),
            (
                "Slash Zebra crossing the road.",
                "zebra",
                "crossing the road.",
            ),
            ("Slash.", "", ""),
            ("slash", "", ""),
            ("Slash – ?", "", "– ?"),
            ("Slash Überweisung prüfen", "überweisung", "prüfen"),
        ] {
            assert_eq!(
                heard(transcript),
                command(name, false, rest),
                "{transcript}"
            );
        }
    }

    #[test]
    fn slash_paste_becomes_a_marker_anywhere() {
        for (transcript, marked) in [
            ("Slash paste.", "[[PASTE]]."),
            ("Splash paste.", "[[PASTE]]."),
            (
                "here's the error, slash paste, what does it mean?",
                "here's the error, [[PASTE]], what does it mean?",
            ),
            (
                "compare slash paste with Slash, Paste.",
                "compare [[PASTE]] with [[PASTE]].",
            ),
            ("é (slash paste) é", "é ([[PASTE]]) é"),
        ] {
            assert_eq!(
                heard(transcript),
                Spoken::ordinary(marked.to_string()),
                "{transcript}"
            );
        }
        for transcript in ["cut and paste it", "a splash paste", "slash pasted"] {
            assert!(!heard(transcript).text.contains(PASTE_MARKER));
        }
    }

    #[test]
    fn paste_can_be_an_argument_but_not_a_name() {
        assert_eq!(
            heard("slash details slash paste"),
            command("details", true, "[[PASTE]]")
        );
        assert_eq!(heard("slash slash paste"), command("", false, "[[PASTE]]"));
    }

    #[test]
    fn short_arguments_are_kept_as_heard() {
        let terms = ["Kubernetes".to_string()];
        for (rest, expected) in [
            ("", Some("")),
            ("high.", Some("high")),
            ("File.", Some("file")),
            ("add, Fix it.", Some("add, Fix it")),
            ("API docs.", Some("API docs")),
            ("I agree?", Some("I agree?")),
            ("Kubernetes.", Some("Kubernetes")),
            ("Über alles", Some("über alles")),
            ("[[PASTE]].", Some("[[PASTE]]")),
            (
                "[[PASTE]] [[PASTE]] [[PASTE]] [[PASTE]].",
                Some("[[PASTE]] [[PASTE]] [[PASTE]] [[PASTE]]"),
            ),
            ("the new calendar feature.", None),
        ] {
            assert_eq!(
                command("talk", true, rest).text_as_heard(&terms).as_deref(),
                expected,
                "{rest}"
            );
        }
    }

    #[test]
    fn only_bare_pastes_skip_the_cleanup_outside_a_command() {
        let as_heard = |text: &str| Spoken::ordinary(text.to_string()).text_as_heard(&[]);
        assert_eq!(as_heard("[[PASTE]].").as_deref(), Some("[[PASTE]]."));
        assert_eq!(as_heard("Fix [[PASTE]]."), None);
        assert_eq!(as_heard("high."), None);
    }

    #[test]
    fn a_command_or_a_paste_has_no_line_breaks() {
        assert_eq!(command("talk", true, "").line(""), "/talk");
        assert_eq!(
            command("spec", true, "").line("The page:\n\n- one\n- two"),
            "/spec The page: - one - two"
        );
        let marked = "Look:\r\n[[PASTE]].\n\n1. Explain it.\n2. Fix it.";
        assert_eq!(
            Spoken::ordinary(marked.to_string()).line(marked),
            "Look: [[PASTE]]. 1. Explain it. 2. Fix it."
        );
        assert_eq!(
            Spoken::ordinary(String::new()).line("a\n\nb  c"),
            "a\n\nb  c"
        );
    }

    #[test]
    fn segments_follow_the_spoken_order() {
        assert_eq!(
            segments("Here's the error, [[PASTE]], what does it mean?"),
            [
                text("Here's the error, "),
                Segment::Paste,
                text(" what does it mean?")
            ]
        );
        assert_eq!(segments("[[PASTE]]."), [Segment::Paste]);
        assert_eq!(
            segments("/details [[PASTE]] [[PASTE]]?"),
            [
                text("/details "),
                Segment::Paste,
                text(" "),
                Segment::Paste,
                text("?")
            ]
        );
        assert_eq!(segments("[[PASTE]].env"), [Segment::Paste, text(".env")]);
    }

    #[test]
    fn leaving_out_pastes_joins_the_text() {
        let left = |line| without_pastes(&segments(line));
        assert_eq!(
            left("Here's the error, [[PASTE]], what does it mean?"),
            [text("Here's the error, what does it mean?")]
        );
        assert_eq!(left("/details [[PASTE]]"), [text("/details")]);
        assert_eq!(left("[[PASTE]] [[PASTE]]"), []);
    }
}
