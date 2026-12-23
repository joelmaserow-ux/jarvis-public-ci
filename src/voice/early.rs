//! Acting while the person is still talking (Skydive parity #3): what has already been started from an
//! interim reading, and what is left to send when the final sentence arrives. Pure.

/// Fewest stable words before a task is started from an interim reading.
pub const EARLY_MIN_WORDS: usize = 5;

/// A word as spoken (to send on) and as compared (lowercase letters and digits).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Token {
    pub said: String,
    pub key: String,
}

/// A word as compared. Digits are part of it ("tab 2" is not "tab 3"), so this is not phrase::norm, which drops them.
pub fn key(word: &str) -> String {
    word.to_lowercase().replace('\u{2019}', "'").chars().filter(|c| c.is_ascii_alphanumeric() || *c == '\'').collect()
}

/// The compared words of a text, one space apart.
pub fn keys(text: &str) -> String {
    text.split_whitespace().map(key).filter(|k| !k.is_empty()).collect::<Vec<_>>().join(" ")
}

pub fn tokens(text: &str) -> Vec<Token> {
    text.split_whitespace()
        .filter_map(|word| {
            let key = key(word);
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
    /// Jarvis 1.5.19: `prev` came from the early pause (Tail) reading; `in_tail` is set while a Tail is handled.
    pub prev_tail: bool,
    pub in_tail: bool,
    pub acted: Acted,
}

/// The last interim reading's words, once two readings agree on at least `EARLY_MIN_WORDS` leading words.
pub fn stable_start(prev: &[Token], now: &[Token]) -> Option<Vec<Token>> {
    let n = common_prefix(prev, now);
    (n >= EARLY_MIN_WORDS).then(|| now[..n].to_vec())
}

/// When the final sentence arrives after a task was started from `started`: what still has to be sent
/// to that running task. `None`: nothing more. `Some(text)`: send this as a steer.
/// FIX-CLASS final-reading-reruns-a-finished-task (7b5c0, 19 Dec 2026; real-voice CI run: 'MRBeast' then 'marbeast' made a
/// second task open a different page after the first had already finished): two readings of the same words that differ
/// by a letter or two (never a digit) are the same words. OWNER: voice/early.rs near TEST: cargo test --lib near_
pub fn near(a: &str, b: &str) -> bool {
    let digits = |s: &str| s.chars().filter(char::is_ascii_digit).collect::<String>();
    if a == b {
        return true;
    }
    if digits(a) != digits(b) {
        return false;
    }
    let (a, b): (Vec<char>, Vec<char>) = (a.chars().collect(), b.chars().collect());
    // The difference must sit in the last dozen letters (a name or address at the end), never in the verb at the start.
    let same_start = a.iter().zip(&b).take_while(|(x, y)| x == y).count();
    if same_start + 12 < a.len().min(b.len()) {
        return false;
    }
    let limit = (a.len().max(b.len()) / 12).max(2);
    if a.len().abs_diff(b.len()) > limit {
        return false;
    }
    let mut row: Vec<usize> = (0..=b.len()).collect();
    for i in 1..=a.len() {
        let mut prev = row[0];
        row[0] = i;
        for j in 1..=b.len() {
            let cur = row[j];
            row[j] = (prev + usize::from(a[i - 1] != b[j - 1])).min(row[j] + 1).min(row[j - 1] + 1);
            prev = cur;
        }
    }
    row[b.len()] <= limit
}

/// FIX-CLASS final-reading-reruns-a-finished-task, 1.5.1 (Suite K run 50430265032, K7: the circle was drawn from
/// 'Draw a green circle...', then the late reading 'Draw a grain circle...' was sent as a Correction and the redo wiped it).
/// Same number of words, the first word (the action) identical, the same digits, and at most two letters different in
/// all: the same request misheard, wherever in the sentence it sits. 'open'/'close', 'up'/'down', '2'/'3' stay changes.
fn same_words_misheard(started: &[Token], all: &[Token]) -> bool {
    if started.len() != all.len() || started.is_empty() || started[0].key != all[0].key {
        return false;
    }
    let digits = |t: &[Token]| t.iter().flat_map(|w| w.key.chars().filter(char::is_ascii_digit)).collect::<String>();
    if digits(started) != digits(all) {
        return false;
    }
    let mut letters = 0;
    for (a, b) in started.iter().zip(all) {
        if a.key == b.key {
            continue;
        }
        let (a, b): (Vec<char>, Vec<char>) = (a.key.chars().collect(), b.key.chars().collect());
        let mut row: Vec<usize> = (0..=b.len()).collect();
        for i in 1..=a.len() {
            let mut prev = row[0];
            row[0] = i;
            for j in 1..=b.len() {
                let cur = row[j];
                row[j] = (prev + usize::from(a[i - 1] != b[j - 1])).min(row[j] + 1).min(row[j - 1] + 1);
                prev = cur;
            }
        }
        // A short word changed to another short word ("up"/"on", "red"/"rod") is never forgiven: too likely a real change.
        if a.len().min(b.len()) < 4 {
            return false;
        }
        letters += row[b.len()];
    }
    letters <= 2
}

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
            if near(&joined, &said) {
                let rest = &all[i + 1..];
                return (!rest.is_empty()).then(|| join(rest));
            }
            break;
        }
    }
    if near(&all.iter().map(|t| t.key.as_str()).collect::<String>(), &said) || same_words_misheard(started, &all) {
        return None;
    }
    // Whisper changed its mind about the words already acted on: say so, in full.
    Some(format!("Correction, the full request is: {}", final_text.trim()))
}

/// FIX-CLASS held-reply-counted-as-finished-task: a sentence whose early reply was dropped is never lost. It is done
/// again once the person has stopped and nothing is running, unless a later command replaced it. OWNER: voice/early.rs
/// TEST: cargo test --lib dropped_words_
#[derive(Default)]
pub struct Dropped(Option<(String, std::time::Instant)>);

impl Dropped {
    /// Older than this and the moment has passed: doing it now would surprise.
    const AGE: std::time::Duration = std::time::Duration::from_secs(15);

    pub fn keep(&mut self, words: String, now: std::time::Instant) {
        self.0 = Some((words, now));
    }

    pub fn cancel(&mut self) {
        self.0 = None;
    }

    pub fn due(&mut self, hearing: bool, busy: bool, now: std::time::Instant) -> Option<String> {
        if self.0.as_ref().is_some_and(|(_, at)| now.duration_since(*at) > Self::AGE) {
            self.0 = None;
        }
        if hearing || busy {
            return None;
        }
        self.0.take().map(|(words, _)| words)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn near_a_letter_or_two_is_the_same_word_but_never_a_number() {
        assert!(near("openchromeandgotoinstagramcommrbeast", "openchromeandgotoinstagramcommarbeast"));
        assert!(rest_after(&tokens("Open Chrome and go to instagram.com/MRBeast"), "Open Chrome and go to instagram.com/marbeast.").is_none());
        // Planted: a different word, a different number, or an opposite verb is still a correction.
        assert!(!near("closetab2nowplease", "closetab3nowplease"));
        assert!(!near("sendittoalanandsaythanks", "sentittoalanandsaythanks"), "a changed verb at the start is a correction");
        assert!(rest_after(&tokens("Open Chrome and go to youtube"), "Close Chrome and go to youtube").unwrap().starts_with("Correction"));
        assert!(!near("scrollup", "scrolldown"));
    }

    #[test]
    fn near_a_misheard_word_mid_sentence_is_the_same_request() {
        // Real: Suite K run 50430265032 K7.
        assert!(rest_after(&tokens("Draw a green circle in the middle of the screen."), "Draw a grain circle in the middle of the screen.").is_none());
        // Planted: action word, a number, or a short word changed is still a correction.
        assert!(rest_after(&tokens("Open the cake tab"), "Close the cake tab").unwrap().starts_with("Correction"));
        assert!(rest_after(&tokens("Scroll the second tab down a bit"), "Scroll the third tab down a bit").unwrap().starts_with("Correction"));
        assert!(rest_after(&tokens("Draw a red circle in the middle of the screen"), "Draw a rod circle in the middle of the screen").unwrap().starts_with("Correction"));
        assert!(rest_after(&tokens("Scroll up on both tabs please"), "Scroll on on both tabs please").unwrap().starts_with("Correction"));
    }

    #[test]
    fn numbers_are_words_and_a_changed_number_is_a_correction() {
        assert_eq!(join(&tokens("Set a timer for 5 minutes now")), "Set a timer for 5 minutes now");
        assert_eq!(tokens("Set a timer for 10.").last().unwrap().key, "10");
        assert!(rest_after(&tokens("Close tab 2"), "Close tab 3").unwrap().starts_with("Correction"));
        assert!(rest_after(&tokens("Close tab 2"), "Close tab 2.").is_none());
    }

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

#[cfg(test)]
mod dropped_tests {
    use super::Dropped;
    use std::time::{Duration, Instant};

    #[test]
    fn dropped_words_are_done_again_once_quiet() {
        for words in ["Send it to him.", "Can you open that thing?", "Look something up for me"] {
            let (mut d, t) = (Dropped::default(), Instant::now());
            d.keep(words.into(), t);
            assert_eq!(d.due(true, false, t), None);
            assert_eq!(d.due(false, true, t), None);
            assert_eq!(d.due(false, false, t + Duration::from_secs(2)).as_deref(), Some(words));
            assert_eq!(d.due(false, false, t + Duration::from_secs(3)), None);
        }
    }

    #[test]
    fn dropped_words_expire_or_are_replaced() {
        let (mut d, t) = (Dropped::default(), Instant::now());
        d.keep("open that".into(), t);
        assert_eq!(d.due(false, false, t + Duration::from_secs(16)), None);
        d.keep("open that".into(), t);
        d.cancel();
        assert_eq!(d.due(false, false, t), None);
    }
}
