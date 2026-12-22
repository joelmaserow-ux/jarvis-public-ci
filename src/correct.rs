//! 1.6.44 idea 38 (Joel 21 Dec 2026): learn from corrections. "No, I meant X", "that's wrong, it's X", "not that one, the Y":
//! the correction is saved to Jarvis's memory (models::brain memory, the file 1.6.34 uses, so every later task carries it),
//! and the task is done again with the fix. Jarvis says "Got it, X not Y."
//! OWNER: correct.rs TEST: cargo test --lib correct_

use std::sync::LazyLock;

use regex::Regex;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Correction {
    /// What the person meant.
    pub right: String,
    /// What Jarvis got wrong, when said ("not Manly") or guessed from the last task.
    pub wrong: Option<String>,
    /// "not that one, the Y": a choice between things, not a misheard word.
    pub choice: bool,
}

static NO_MEANT: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"^(?:(?:jarvis|ok|okay|sorry|um|uh)\s+)*(?:no|nope|nah|wrong)\s+(?:(?:i|we)\s+(?:meant|mean|said)|i want(?:ed)?)\s+(?P<x>.+)$").unwrap()
});
static NO_MEANT_STRICT: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"^(?:(?:jarvis|ok|okay|sorry|um|uh)\s+)*(?:(?:no|nope|nah)\s+)?(?:(?:i|we)\s+(?:meant|mean))\s+(?P<x>.+)$").unwrap()
});
static WRONG_ITS: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"^(?:(?:jarvis|ok|okay|no|nope|sorry)\s+)*(?:that'?s|that is|this is|it'?s|it is)\s+(?:wrong|not right|incorrect|not what (?:i|we) (?:meant|said|asked(?: for)?))\s+(?:it'?s|it is|i meant|i said|i want(?:ed)?|the)\s+(?P<x>.+)$").unwrap()
});
static NOT_THAT_ONE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"^(?:(?:jarvis|ok|okay|no|nope|sorry)\s+)*not\s+(?:that|this|the first|the wrong)\s+one\s+(?:the|my|i meant the|i want the|i wanted the)\s+(?P<x>.+)$").unwrap()
});
static NOT_Y: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"^(?P<x>.+?)\s+not\s+(?P<y>.+)$").unwrap());

fn clean(s: &str) -> String {
    s.trim().trim_matches(|c: char| !c.is_alphanumeric() && c != '\'').trim().to_string()
}

/// Read a correction. The words keep their own capitals ("Bondi"), so the saved line and the read-back are right.
pub fn read(text: &str) -> Option<Correction> {
    let spaced: String = text.chars().map(|c| if matches!(c, ',' | '.' | '!' | '?' | ';' | ':') { ' ' } else { c }).collect();
    let said = spaced.replace('\u{2019}', "'").split_whitespace().collect::<Vec<_>>().join(" ");
    if said.split_whitespace().count() > 16 || said.split_whitespace().count() < 3 {
        return None;
    }
    // Regexes are case-insensitive for the lead words only: match on a lowercase copy, cut the answer from the original.
    let lower = said.to_lowercase();
    if lower.len() != said.len() {
        return None;
    }
    for (re, choice) in [(&*WRONG_ITS, false), (&*NOT_THAT_ONE, true), (&*NO_MEANT_STRICT, false), (&*NO_MEANT, false)] {
        if let Some(c) = re.captures(&lower) {
            let x = c.name("x")?;
            let original = &said[said.len() - (lower.len() - x.start())..];
            let (right, wrong) = match NOT_Y.captures(original) {
                Some(n) if !choice => (clean(&n["x"]), Some(clean(&n["y"]))),
                _ => (clean(original), None),
            };
            // "I meant to call John later" is a sentence of its own, not a correction.
            if right.is_empty() || right.split_whitespace().count() > 8 || right.to_lowercase().starts_with("to ") {
                return None;
            }
            if matches!(right.to_lowercase().as_str(), "it" | "that" | "this" | "so" | "you" | "what i said") {
                return None;
            }
            return Some(Correction { right, wrong: wrong.filter(|w| !w.is_empty()), choice });
        }
    }
    None
}

/// Words that never count as the wrong word.
const SKIP: &[&str] = &["the", "a", "an", "to", "of", "in", "on", "at", "for", "and", "my", "open", "show", "go", "find", "search", "check"];

pub(crate) fn edit_distance(a: &str, b: &str) -> usize {
    let (a, b): (Vec<char>, Vec<char>) = (a.chars().collect(), b.chars().collect());
    let mut prev: Vec<usize> = (0..=b.len()).collect();
    for i in 1..=a.len() {
        let mut cur = vec![i];
        for j in 1..=b.len() {
            let cost = usize::from(a[i - 1] != b[j - 1]);
            cur.push((prev[j] + 1).min(cur[j - 1] + 1).min(prev[j - 1] + cost));
        }
        prev = cur;
    }
    prev[b.len()]
}

/// The word in the last task most like the corrected word ("Manly" for "Bondi" in "weather in Manly"): the word at the
/// same place, or the closest in spelling. None when nothing is plausibly the one meant.
pub fn guess_wrong(last_task: &str, right: &str) -> Option<String> {
    let want = right.split_whitespace().find(|w| !SKIP.contains(&w.to_lowercase().as_str()))?.to_lowercase();
    let words: Vec<String> = last_task
        .split(|c: char| !c.is_alphanumeric() && c != '\'')
        .filter(|w| !w.is_empty() && !SKIP.contains(&w.to_lowercase().as_str()))
        .map(str::to_owned)
        .collect();
    // A name or place word (capitalised, not first) is the likeliest slip; otherwise the closest spelling.
    let capitalised: Vec<&String> = words.iter().skip(1).filter(|w| w.chars().next().is_some_and(char::is_uppercase)).collect();
    if let Some(w) = capitalised.last() {
        if w.to_lowercase() != want {
            return Some((*w).clone());
        }
    }
    let (best, d) = words.iter().map(|w| (w, edit_distance(&w.to_lowercase(), &want))).min_by_key(|(_, d)| *d)?;
    (d > 0 && d * 2 <= want.chars().count().max(best.chars().count())).then(|| best.clone())
}

/// What is said back: "Got it, Bondi not Manly."
pub fn got_it(c: &Correction) -> String {
    match &c.wrong {
        Some(w) => format!("Got it, {} not {}.", c.right, w),
        None => format!("Got it, {}.", c.right),
    }
}

/// The lesson saved to memory (one plain sentence; the brain follows it on every later task).
pub fn lesson(c: &Correction, last_task: Option<&str>) -> String {
    let said = last_task.map(|t| t.trim().trim_end_matches('.')).filter(|t| !t.is_empty());
    match (&c.wrong, said, c.choice) {
        (Some(w), Some(t), _) => format!("Correction: when he said \"{t}\" he meant {}, not {w}.", c.right),
        (Some(w), None, _) => format!("Correction: he meant {}, not {w}.", c.right),
        (None, Some(t), true) => format!("Correction: after \"{t}\" he wanted the {}, not the first one picked; ask or pick that kind next time.", c.right),
        (None, Some(t), false) => format!("Correction: when he said \"{t}\" he meant {}.", c.right),
        (None, None, _) => format!("Correction: he meant {}.", c.right),
    }
}

/// The task that does the last job again with the fix.
pub fn redo_task(c: &Correction, last_task: Option<&str>) -> String {
    let before = last_task.map(|t| format!(" earlier: \"{}\".", t.trim())).unwrap_or_else(|| " earlier.".into());
    let wrong = c.wrong.as_ref().map(|w| format!(", not {w}")).unwrap_or_default();
    let how = if c.choice { "They wanted a different one:" } else { "Your last result was wrong. They meant:" };
    format!(
        "CORRECTION. The person's last task was{before} {how} {}{wrong}. Do the task again now with that fix, and undo or close the wrong result first where you can. Say in one short line what you changed.",
        c.right
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    fn r(t: &str) -> Option<(String, Option<String>, bool)> {
        read(t).map(|c| (c.right, c.wrong, c.choice))
    }

    #[test]
    fn correct_phrases_are_read() {
        assert_eq!(r("No, I meant the Bondi office, not Manly."), Some(("the Bondi office".into(), Some("Manly".into()), false)));
        assert_eq!(r("No, I meant Bondi"), Some(("Bondi".into(), None, false)));
        assert_eq!(r("No, I said Bondi"), Some(("Bondi".into(), None, false)));
        assert_eq!(r("I meant Bondi, not Manly"), Some(("Bondi".into(), Some("Manly".into()), false)));
        assert_eq!(r("That's wrong, it's Coogee."), Some(("Coogee".into(), None, false)));
        assert_eq!(r("That is wrong, it's the blue one, not the red one"), Some(("the blue one".into(), Some("the red one".into()), false)));
        assert_eq!(r("Not that one, the Gmail account."), Some(("Gmail account".into(), None, true)));
        assert_eq!(r("not that one, my work calendar"), Some(("work calendar".into(), None, true)));
    }

    #[test]
    fn correct_ordinary_sentences_are_not_corrections() {
        for t in ["No", "No, open Chrome", "that's wrong", "open the Bondi office", "I mean it", "It's raining in Bondi", "that's right", "not now",
                  "No thanks I am fine", "tell Jon I meant to call", "I said I would be late.", "I meant to call John later.",
                  "we said we would go", "no, I meant to call John"] {
            assert!(read(t).is_none(), "{t}: {:?}", read(t));
        }
    }

    #[test]
    fn correct_guesses_the_slip_from_the_last_task() {
        assert_eq!(guess_wrong("Show the weather in Manly", "Bondi"), Some("Manly".into()));
        assert_eq!(guess_wrong("Check the weather in Banda", "Bondi"), Some("Banda".into()));
        assert_eq!(guess_wrong("open the sales sheet", "Sales"), None, "same word is not a slip");
    }

    #[test]
    fn correct_read_back_and_lesson_and_redo() {
        let c = read("No, I meant Bondi, not Manly").unwrap();
        assert_eq!(got_it(&c), "Got it, Bondi not Manly.");
        let l = lesson(&c, Some("Show the weather in Manly."));
        assert!(l.contains("Bondi") && l.contains("Manly") && l.len() < 240, "{l}");
        let t = redo_task(&c, Some("Show the weather in Manly"));
        assert!(t.contains("Show the weather in Manly") && t.contains("Bondi, not Manly"), "{t}");
        let c2 = Correction { right: "Bondi".into(), wrong: None, choice: false };
        assert_eq!(got_it(&c2), "Got it, Bondi.");
        for s in [got_it(&c), l, t] {
            assert!(!s.contains('\u{2014}') && !s.contains('\u{2013}'));
        }
    }
}
