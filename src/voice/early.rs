//! Acting while the person is still talking (Skydive parity #3): what has already been started from an
//! interim reading, and what is left to send when the final sentence arrives. Pure.

use super::phrase::norm;

/// Fewest stable words before a task is started from an interim reading.
pub const EARLY_MIN_WORDS: usize = 5;

/// A word as spoken (to send on) and as compared (lowercase letters).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Token {
    pub said: String,
    pub key: String,
}

pub fn tokens(text: &str) -> Vec<Token> {
    text.split_whitespace()
        .filter_map(|word| {
            let key = norm(word);
            (!key.is_empty()).then(|| Token { said: word.to_string(), key })
        })
        .collect()
}

pub fn common_prefix(a: &[Token], b: &[Token]) -> usize {
    a.iter().zip(b).take_while(|(x, y)| x.key == y.key).count()
}

pub fn join(tokens: &[Token]) -> String {
    tokens.iter().map(|t| t.said.as_str()).collect::<Vec<_>>().join(" ")
}

/// What an interim reading already did for the sentence being spoken.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub enum Acted {
    #[default]
    Nothing,
    Stop,
    Instant(Vec<Token>),
    /// A task was started from these words.
    Task(Vec<Token>),
}

#[derive(Debug, Default)]
pub struct Early {
    pub prev: Vec<Token>,
    pub acted: Acted,
}

/// The last interim reading's words, once two readings agree on at least `EARLY_MIN_WORDS` leading words.
pub fn stable_start(prev: &[Token], now: &[Token]) -> Option<Vec<Token>> {
    let n = common_prefix(prev, now);
    (n >= EARLY_MIN_WORDS).then(|| now[..n].to_vec())
}

/// When the final sentence arrives after a task was started from `started`: what still has to be sent
/// to that running task. `None`: nothing more. `Some(text)`: send this as a steer.
pub fn rest_after(started: &[Token], final_text: &str) -> Option<String> {
    let all = tokens(final_text);
    if common_prefix(started, &all) == started.len() {
        let rest = &all[started.len()..];
        return (!rest.is_empty()).then(|| join(rest));
    }
    // Jarvis 1.4.0: the fast and accurate readings often split words differently ("MrBeast" / "Mr Beast",
    // "WhatsApp" / "Whats app"). Same letters = same words: only what comes after them is new.
    let said: String = started.iter().map(|t| t.key.as_str()).collect();
    let mut joined = String::new();
    for (i, token) in all.iter().enumerate() {
        joined.push_str(&token.key);
        if joined.len() >= said.len() {
            if joined == said {
                let rest = &all[i + 1..];
                return (!rest.is_empty()).then(|| join(rest));
            }
            break;
        }
    }
    // Whisper changed its mind about the words already acted on: say so, in full.
    Some(format!("Correction, the full request is: {}", final_text.trim()))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn two_readings_that_agree_on_five_words_start_the_task_without_their_unsteady_tail() {
        let a = tokens("Find the cheapest flight to Mel");
        let b = tokens("Find the cheapest flight to Melbourne next");
        assert_eq!(join(&stable_start(&a, &b).unwrap()), "Find the cheapest flight to");
    }

    #[test]
    fn planted_readings_that_disagree_or_are_short_do_not_start_anything() {
        assert!(stable_start(&tokens("what time is"), &tokens("what time is it")).is_none());
        assert!(stable_start(&tokens("open the red door now"), &tokens("close the red door now")).is_none());
        assert!(stable_start(&[], &tokens("find the cheapest flight to melbourne")).is_none());
    }

    #[test]
    fn the_final_sentence_adds_only_what_was_not_started() {
        let started = tokens("Find the cheapest flight to");
        assert_eq!(rest_after(&started, "Find the cheapest flight to Melbourne next week."), Some("Melbourne next week.".into()));
        assert_eq!(rest_after(&started, "Find the cheapest flight to."), None);
        // 1.4.0: a different word split of the same letters is not a correction.
        assert_eq!(rest_after(&tokens("Open the Instagram page of MrBeast"), "Open the Instagram page of Mr Beast."), None);
        assert_eq!(rest_after(&tokens("Message Alan on WhatsApp"), "Message Alan on Whats app saying hi"), Some("saying hi".into()));
        let said = rest_after(&started, "Fine the cheapest flight to Melbourne").unwrap();
        assert!(said.starts_with("Correction"), "{said}");
    }
}
