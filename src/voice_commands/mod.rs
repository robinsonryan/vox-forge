//! Spoken slash commands ("slash code review") and "slash paste".
//!
//! Pure text handling: a transcript goes in, and the command, the text to clean
//! up and the pieces to type come out. The known names live in [`list`].

pub mod list;

use std::cmp::Reverse;
use std::ops::Range;
use std::sync::LazyLock;

use regex::Regex;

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

/// A `/name` at the start of a word: not "and/or", not the "//" of a link.
static INLINE_COMMAND: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"(?:^|[^\w/])/([A-Za-z0-9_-]+)").expect("valid regex"));

/// A `/name` anywhere, also joined to the word before it: "src/config".
static SLASH_NAME: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"/([A-Za-z0-9_-]+)").expect("valid regex"));

/// Words next to a "slash name" that make it part of a spoken path.
const PATH_WORDS: [&str; 2] = ["dot", "tilde"];

/// A transcript split into its slash command and the rest.
#[derive(Debug, PartialEq, Eq)]
pub struct Spoken {
    /// `None` for ordinary text.
    pub command: Option<SpokenCommand>,
    /// The text after the command, with [`PASTE_MARKER`] for each "slash paste"
    /// and `/name` for each inline command.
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
    /// Text without a leading command.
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
    /// three words, or nothing but clipboard spots and inline commands (the LLM
    /// answers that there is no content).
    pub fn text_as_heard(&self, terms: &[String]) -> Option<String> {
        let has_words = INLINE_COMMAND
            .replace_all(&self.text.replace(PASTE_MARKER, ""), "")
            .contains(char::is_alphanumeric);
        if self.command.is_some() {
            let is_short = self.text.split_whitespace().count() <= MAX_SHORT_ARGUMENTS;
            // The "?" of "slash wait, what?" is not part of the command.
            let last = self.text.split_whitespace().last().unwrap_or_default();
            let ends_in_command = !inline_commands(last).is_empty();
            return (is_short || !has_words).then(|| {
                let text = self
                    .text
                    .trim_end_matches(|c| c == '.' || (ends_in_command && matches!(c, '?' | '!')));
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

/// Find the slash command, the clipboard spots and the inline commands in a
/// transcript. Without any, the text is the transcript, unchanged.
pub fn parse(transcript: &str, known: &[KnownCommand]) -> Spoken {
    let mut spoken = parse_from_slash(after_fillers(transcript), known);
    if spoken.is_ordinary() {
        spoken.text = transcript.to_string();
    }
    spoken.text = mark_commands(&spoken.text, known);
    spoken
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

    let candidates = name_words(&text, &words[1..]);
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

/// The words after "slash" that can be part of a command name.
fn name_words<'a>(text: &'a str, words: &[Range<usize>]) -> Vec<&'a str> {
    words
        .iter()
        .map(|range| &text[range.clone()])
        .take_while(|word| !word.contains(PASTE_MARKER))
        .take(MAX_NAME_WORDS)
        .collect()
}

/// The exact command name after `words[0]`, a "slash" that does not start the
/// dictation, and the number of words it takes.
///
/// The name ends with its sentence, and a comma right after "slash" also
/// separates the two. A comma inside a name is only a pause: "slash wait, what".
fn inline_match(
    text: &str,
    words: &[Range<usize>],
    known: &[KnownCommand],
) -> Option<(SpokenCommand, usize)> {
    if normalise(&text[words.first()?.clone()]) != "slash" {
        return None;
    }
    let reach = words
        .windows(2)
        .take(MAX_NAME_WORDS)
        .enumerate()
        .take_while(|(i, pair)| {
            let gap = gap(text, &pair[0], &pair[1]);
            !ends_sentence(gap) && (*i > 0 || !gap.contains(','))
        })
        .count();
    exact_match(&name_words(text, &words[1..=reach]), known)
}

/// The spaces and punctuation between two words that follow each other.
fn gap<'a>(text: &'a str, before: &Range<usize>, after: &Range<usize>) -> &'a str {
    let is_word = char::is_alphanumeric;
    let start = text[..before.end].trim_end_matches(|c| !is_word(c)).len();
    let end = text[after.start..]
        .find(is_word)
        .map_or(text.len(), |i| after.start + i);
    &text[start..end]
}

fn ends_sentence(gap: &str) -> bool {
    gap.contains(['.', '?', '!', '\n', '\r'])
}

/// For each word, whether it is the "slash" of a command name that is part of
/// a spoken path, such as "src slash config slash app dot rs".
///
/// That is a "slash name" next to one of the [`PATH_WORDS`], or in a row of
/// them with a "slash" that is no command. The whole row is then a path; a row
/// of commands and pastes alone is not.
fn path_parts(text: &str, words: &[Range<usize>], known: &[KnownCommand]) -> Vec<bool> {
    let heard: Vec<String> = words.iter().map(|w| normalise(&text[w.clone()])).collect();
    // Whether the words before and at `i` are said without a pause.
    let is_joined = |i: usize| {
        i > 0
            && i < words.len()
            && !ends_sentence(gap(text, &words[i - 1], &words[i]))
            && !gap(text, &words[i - 1], &words[i]).contains(',')
    };
    let is_path_word = |i: usize| PATH_WORDS.contains(&heard[i].as_str());

    let mut is_part = vec![false; words.len()];
    let mut i = 0;
    while i < words.len() {
        if heard[i] != "slash" {
            i += 1;
            continue;
        }
        let mut is_path = is_joined(i) && is_path_word(i - 1);
        let mut names = Vec::new();
        loop {
            if let Some((_, used)) = inline_match(text, &words[i..], known) {
                names.push(i);
                i += used + 1;
            } else {
                // One word can be a folder: "slash app slash config". More
                // words, or none, do not join this "slash" to the next.
                let has_folder = is_joined(i + 1) && heard[i + 1] != "slash";
                is_path |= has_folder || !names.is_empty();
                i += 1 + usize::from(has_folder);
            }
            if !is_joined(i) || heard[i] != "slash" {
                break;
            }
        }
        is_path |= is_joined(i) && is_path_word(i);
        for name in names {
            is_part[name] = is_path;
        }
    }
    is_part
}

/// Replace each "slash" and exact command name with `/name`, keeping the
/// punctuation around it. Only the end of a sentence between a command and a
/// command or paste right after it is dropped. A spoken path stays as heard.
fn mark_commands(text: &str, known: &[KnownCommand]) -> String {
    let words = word_ranges(text);
    let is_path_part = path_parts(text, &words, known);
    let mut result = String::with_capacity(text.len());
    let mut copied = 0;
    let mut after_command = false;
    let mut i = 0;
    while i < words.len() {
        let word = &text[words[i].clone()];
        let is_paste = word.contains(PASTE_MARKER);
        let found = inline_match(text, &words[i..], known).filter(|_| !is_path_part[i]);
        if !is_paste && found.is_none() {
            i += 1;
            continue;
        }

        let lead = word.find(char::is_alphanumeric).unwrap_or_default();
        let start = words[i].start + if is_paste { 0 } else { lead };
        let between = &text[copied..start];
        let is_sentence_end = |c: char| matches!(c, '.' | '?' | '!');
        if after_command
            && between
                .chars()
                .all(|c| c.is_whitespace() || is_sentence_end(c))
        {
            result.extend(between.chars().filter(|c| !is_sentence_end(*c)));
        } else {
            result.push_str(between);
        }
        copied = start;
        after_command = found.is_some();
        if let Some((command, used)) = found {
            i += used;
            result.push('/');
            result.push_str(&command.name);
            copied = text[..words[i].end]
                .trim_end_matches(|c: char| !c.is_alphanumeric())
                .len();
        }
        i += 1;
    }
    result.push_str(&text[copied..]);
    result
}

/// Replace each "slash paste" with the marker, keeping the punctuation around it.
///
/// Unless "slash" starts the dictation, "paste" must be in the same sentence. A
/// comma between them is only a pause.
fn mark_pastes(transcript: &str) -> String {
    let words = word_ranges(transcript);
    let mut result = String::with_capacity(transcript.len());
    let mut copied = 0;
    for (i, pair) in words.windows(2).enumerate() {
        let (slash, paste) = (&transcript[pair[0].clone()], &transcript[pair[1].clone()]);
        let heard = normalise(slash);
        let is_slash = heard == "slash" || (words.len() == 2 && heard == MISHEARD_SLASH);
        if !is_slash || normalise(paste) != "paste" {
            continue;
        }
        if i > 0 && ends_sentence(gap(transcript, &pair[0], &pair[1])) {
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

/// The names of the `/name` words in a text, in order.
pub fn inline_commands(text: &str) -> Vec<&str> {
    INLINE_COMMAND
        .captures_iter(text)
        .filter_map(|found| found.get(1))
        .map(|name| name.as_str())
        .collect()
}

/// Whether a cleaned-up text still has every clipboard spot and inline command
/// of the transcript, each the same number of times.
///
/// A command may be joined to the word before it ("src/config"). A spoken path
/// can become a `/name` as well, so "slash name" counts too, but a command may
/// not turn back into spoken words.
pub fn keeps_spoken_parts(transcript: &str, cleaned: &str) -> bool {
    let markers = |text: &str| text.matches(PASTE_MARKER).count();
    let written = |text: &str, name: &str| {
        SLASH_NAME
            .captures_iter(text)
            .filter(|found| found.get(1).is_some_and(|n| n.as_str() == name))
            .count()
    };
    let spoken = |text: &str, name: &str| {
        let heard = format!("slash{}", normalise(name));
        normalise(text).matches(&heard).count()
    };
    markers(transcript) == markers(cleaned)
        && inline_commands(transcript).into_iter().all(|name| {
            let (before, after) = (spoken(transcript, name), spoken(cleaned, name));
            after <= before && written(transcript, name) + before == written(cleaned, name) + after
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
            "The date or slash time field is wrong",
            "",
        ] {
            let spoken = heard(transcript);
            assert_eq!(spoken, Spoken::ordinary(transcript.to_string()));
            assert!(spoken.is_ordinary());
        }
    }

    #[test]
    fn exact_names_after_slash_become_commands_anywhere() {
        for (transcript, expected) in [
            ("Then try a slash talk.", "Then try a /talk."),
            (
                "Run slash status harness, then (slash Wait, what?) again",
                "Run /status-harness, then (/wait-what?) again",
            ),
            ("First\nslash log out\nthen", "First\n/logout\nthen"),
            ("or slash talk – maybe", "or /talk – maybe"),
            ("slashes, a slash slash talk", "slashes, a slash /talk"),
            // The stop between two commands goes, other punctuation stays.
            (
                "Try slash talk. Slash details, slash spec. Then stop.",
                "Try /talk /details, /spec. Then stop.",
            ),
            ("Um, splash of slash talk", "Um, splash of /talk"),
            ("Uh huh, slash compact.", "Uh huh, /compact."),
            // Accepted: an ordinary sentence with an exact name.
            ("We should slash cost by half", "We should /cost by half"),
        ] {
            let spoken = heard(transcript);
            assert_eq!(spoken, Spoken::ordinary(expected.to_string()));
            assert!(spoken.is_ordinary(), "{transcript}");
        }
        for transcript in [
            "Then a slash detail.",
            "Then a slash cue the music.",
            "Then a splash details.",
            "Then a flash talk.",
            "Then slash zebra.",
        ] {
            assert_eq!(heard(transcript), Spoken::ordinary(transcript.to_string()));
        }
    }

    #[test]
    fn a_command_name_in_a_spoken_path_stays_as_heard() {
        for transcript in [
            "open src slash config slash app dot rs",
            "look at dot claude slash agents slash reviewer dot md",
            "open src slash config dot rs",
            "run dot slash init now",
            "look in tilde slash config",
            // Every part of a path stays, also known names in a row.
            "open src slash config slash agents slash app dot rs",
            "open lib slash app slash config slash agents",
            "list src slash config slash",
        ] {
            assert_eq!(heard(transcript), Spoken::ordinary(transcript.to_string()));
        }
        for (transcript, expected) in [
            ("import slash export", "import /export"),
            // Several commands in a row are not a path.
            (
                "Run slash talk slash details slash paste",
                "Run /talk /details [[PASTE]]",
            ),
            // The end of a sentence or a comma ends a path.
            (
                "Open src slash app. Slash talk. Dot the i.",
                "Open src slash app. /talk. Dot the i.",
            ),
            ("Try slash talk, slash zebra", "Try /talk, slash zebra"),
            (
                "slash the price and slash talk",
                "slash the price and /talk",
            ),
        ] {
            let spoken = parse(&format!("Then {transcript}"), &all_known());
            assert_eq!(spoken, Spoken::ordinary(format!("Then {expected}")));
        }

        // The command that starts the dictation keeps its own rule.
        assert_eq!(
            heard("Slash review src slash config slash app dot rs"),
            command("review", true, "src slash config slash app dot rs")
        );
        assert_eq!(
            heard("Slash config dot rs"),
            command("config", true, "dot rs")
        );
        assert_eq!(
            heard("slash code review high and slash simplify"),
            command("code-review", true, "high and /simplify")
        );
    }

    #[test]
    fn an_inline_command_does_not_reach_into_the_next_sentence() {
        for transcript in [
            "Use a forward slash. Run it again.",
            "It ends with a slash. Help me fix that.",
            "Is it a slash? Status is green.",
            "Not a slash! Status is green.",
            "Type a slash, review the diff, and commit.",
            "Put it after the slash.\nStatus is green.",
            "Put it after the slash\nstatus is green",
            "Type a slash . Run it again",
            "Use a forward slash. Paste it here.",
            "Use a forward slash\npaste it here",
        ] {
            assert_eq!(heard(transcript), Spoken::ordinary(transcript.to_string()));
        }
        // The name itself ends with its sentence too.
        assert_eq!(
            heard("Try slash status. Harness the power."),
            Spoken::ordinary("Try /status. Harness the power.".to_string())
        );
        // At the start of a dictation the engine's punctuation still means nothing.
        assert_eq!(heard("Slash. Talk."), command("talk", true, ""));
        assert_eq!(
            heard("Um, slash. Paste."),
            Spoken::ordinary("[[PASTE]].".to_string())
        );
    }

    #[test]
    fn a_reply_keeps_its_commands_also_when_joined_to_a_word() {
        for (transcript, reply, keeps) in [
            ("open src /config", "Open src/config", true),
            ("open src /config now", "Open src/config.rs now", true),
            ("try a /talk.", "Try a /talk.", true),
            ("try a /talk.", "Try a talk.", false),
            ("try a /talk.", "Try a slash talk.", false),
            ("try a /talk.", "Try a /talks.", false),
            ("try a /talk.", "Try /talk /talk.", false),
            // The same name in a path does not stand in for a lost command.
            (
                "run /config on src slash config dot rs",
                "Run /config on src/config.rs",
                true,
            ),
            (
                "run /config on src slash config dot rs",
                "Run it on src/config.rs",
                false,
            ),
            (
                "try /talk on http://x/talk",
                "Try /talk on http://x/talk",
                true,
            ),
            (
                "try /talk on http://x/talk",
                "Try it on http://x/talk",
                false,
            ),
            ("a [[PASTE]] /talk", "A /talk", false),
        ] {
            assert_eq!(keeps_spoken_parts(transcript, reply), keeps, "{reply}");
        }
    }

    #[test]
    fn commands_and_pastes_mix_in_one_dictation() {
        let line = |transcript: &str| {
            let spoken = heard(transcript);
            let text = spoken.text_as_heard(&[]).expect("not for the LLM");
            assert!(spoken.command.as_ref().is_none_or(|c| c.is_clear));
            spoken.line(&text)
        };
        let owner = line("Slash wait what? Slash talk slash paste");
        assert_eq!(owner, "/wait-what /talk [[PASTE]]");
        assert_eq!(
            segments(&owner),
            [text("/wait-what /talk "), Segment::Paste]
        );
        for (transcript, expected) in [
            (
                "Slash wait what. Slash talk. Slash paste.",
                "/wait-what /talk [[PASTE]]",
            ),
            ("Slash talk. Slash wait, what?", "/talk /wait-what"),
            (
                "Slash details slash status harness high.",
                "/details /status-harness high",
            ),
            (
                "Slash talk slash spec slash details slash queue slash print.",
                "/talk /spec /details /queue /print",
            ),
            ("Slash paste, slash talk", "[[PASTE]], /talk"),
        ] {
            assert_eq!(line(transcript), expected, "{transcript}");
        }

        assert_eq!(
            heard("Let's try out a slash paste and then we'll keep going and try a slash talk."),
            Spoken::ordinary(
                "Let's try out a [[PASTE]] and then we'll keep going and try a /talk.".to_string()
            )
        );
        assert_eq!(
            heard("Slash zebra, slash talk"),
            command("zebra", false, "/talk")
        );
    }

    #[test]
    fn slash_paste_is_never_a_command() {
        assert_eq!(
            parse("Try slash paste", &known(&["paste"])),
            Spoken::ordinary("Try [[PASTE]]".to_string())
        );
    }

    #[test]
    fn inline_commands_are_found_in_text() {
        for (text, expected) in [
            ("/talk, then `/wait-what`.", vec!["talk", "wait-what"]),
            ("(/talk) /talk", vec!["talk", "talk"]),
            ("and/or 1/2 / http://x", vec![]),
        ] {
            assert_eq!(inline_commands(text), expected, "{text}");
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
            "Uh huh, slash compacts.",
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
