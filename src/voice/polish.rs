//! 1.6.44 gap b (Joel 21 Dec 2026 5:24pm: "fix its dictation transcription to be better"). What the speech model writes is tidied
//! on the laptop before Claude sees a dictated message, and the model is nudged toward the person's own words:
//! * ums and ahs go (every sentence, and dictation);
//! * spoken punctuation in dictation ("comma", "full stop", "question mark", "new line", "new paragraph") becomes the mark;
//! * spoken numbers beside a time or a percent ("three thirty pm", "twenty five percent") become digits ("3:30 pm", "25%");
//! * a name close to one the person uses (his memory file, ~/.config/jarvis/vocabulary.txt) is put right ("Bondy" to "Bondi");
//! * the speech model's prompt gets those names added (see `hint_with_vocab`).
//! No em or en dashes are ever produced. OWNER: voice/polish.rs TEST: cargo test --lib polish_

use std::sync::LazyLock;

use regex::Regex;

static FILLER: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"(?i)\b(?:u+m+|u+h+|e+rm+|e+r+|a+h+|h+m+)\b[,.]?\s*").unwrap());

fn tidy_spaces(text: &str) -> String {
    let t = text.split_whitespace().collect::<Vec<_>>().join(" ");
    t.replace(" ,", ",").replace(" .", ".").replace(" ?", "?").replace(" !", "!").replace(",,", ",").replace(", ,", ",").replace(",.", ".")
}

fn capitalise_starts(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut up = true;
    for c in text.chars() {
        if up && c.is_alphabetic() {
            out.extend(c.to_uppercase());
            up = false;
        } else {
            out.push(c);
            if matches!(c, '.' | '?' | '!' | '\n') {
                up = true;
            } else if !c.is_whitespace() && !matches!(c, '"' | '\'' | '(') {
                up = false;
            }
        }
    }
    out
}

/// Ums and ahs removed ("Um, open Chrome" is "open Chrome"); a leading capital is kept.
pub fn strip_fillers(text: &str) -> String {
    if !FILLER.is_match(text) {
        return text.to_string();
    }
    let was_capital = text.trim_start().chars().next().is_some_and(char::is_uppercase);
    let out = tidy_spaces(&FILLER.replace_all(text, " "));
    let out = out.trim_start_matches([',', ' ']).to_string();
    if was_capital { capitalise_starts_first(&out) } else { out }
}

fn capitalise_starts_first(text: &str) -> String {
    let mut chars = text.chars();
    match chars.next() {
        Some(c) => c.to_uppercase().collect::<String>() + chars.as_str(),
        None => String::new(),
    }
}

/// "comma", "full stop", "question mark" ... said aloud become the mark. "period" only counts at the very end.
pub fn spoken_punctuation(text: &str) -> String {
    const MARKS: &[(&str, &str)] = &[
        ("new paragraph", "\n\n"),
        ("new line", "\n"),
        ("full stop", "."),
        ("question mark", "?"),
        ("exclamation mark", "."),
        ("exclamation point", "."),
        ("comma", ","),
        ("semicolon", ";"),
        ("colon", ":"),
    ];
    let mut out = format!(" {} ", text.trim());
    let lower_of = |s: &str| s.to_lowercase();
    for (word, mark) in MARKS {
        loop {
            let hay = lower_of(&out);
            let pat = format!(" {word}");
            let Some(at) = hay.find(&pat) else { break };
            let end = at + pat.len();
            // Whole word only ("commas", "colonel" stay).
            if hay[end..].chars().next().is_some_and(|c| c.is_alphanumeric()) {
                // Skip this occurrence by neutralising it, then go on looking.
                out.replace_range(at..at + 1, "\u{1}");
                continue;
            }
            // `at` is the space before the word; a preceding comma or full stop the model wrote itself goes too.
            let before = out[..at].trim_end_matches([',', '.']).to_string();
            out = format!("{before}{mark} {}", &out[end..]);
        }
    }
    let out = out.replace('\u{1}', " ");
    let trimmed = out.trim();
    let lower = trimmed.to_lowercase();
    let trimmed = if lower.ends_with(" period") || lower.ends_with(" period.") {
        let cut = trimmed.len() - if lower.ends_with('.') { " period.".len() } else { " period".len() };
        format!("{}.", trimmed[..cut].trim_end_matches([',', '.']))
    } else {
        trimmed.to_string()
    };
    let lines: Vec<String> = trimmed.split('\n').map(|l| tidy_spaces(l)).collect();
    capitalise_starts(&lines.join("\n"))
}

fn unit(w: &str) -> Option<u32> {
    Some(match w {
        "zero" | "oh" | "o" => 0,
        "one" => 1,
        "two" => 2,
        "three" => 3,
        "four" => 4,
        "five" => 5,
        "six" => 6,
        "seven" => 7,
        "eight" => 8,
        "nine" => 9,
        "ten" => 10,
        "eleven" => 11,
        "twelve" => 12,
        "thirteen" => 13,
        "fourteen" => 14,
        "fifteen" => 15,
        "sixteen" => 16,
        "seventeen" => 17,
        "eighteen" => 18,
        "nineteen" => 19,
        _ => return None,
    })
}

fn tens(w: &str) -> Option<u32> {
    Some(match w {
        "twenty" => 20,
        "thirty" => 30,
        "forty" => 40,
        "fifty" => 50,
        "sixty" => 60,
        "seventy" => 70,
        "eighty" => 80,
        "ninety" => 90,
        _ => return None,
    })
}

/// A number (0 to 99) at the start of the words and how many words it used.
fn number(words: &[String]) -> Option<(u32, usize)> {
    let w0 = words.first()?.as_str();
    if let Some(t) = tens(w0) {
        if let Some(u) = words.get(1).and_then(|w| unit(w)).filter(|u| (1..=9).contains(u)) {
            return Some((t + u, 2));
        }
        return Some((t, 1));
    }
    if w0 == "oh" || w0 == "o" {
        // "o five" is 05, only meaningful as minutes (the caller asks for two digits).
        return None;
    }
    unit(w0).map(|n| (n, 1))
}

fn ampm(words: &[String]) -> Option<(String, usize)> {
    match (words.first().map(String::as_str), words.get(1).map(String::as_str)) {
        (Some("a"), Some("m")) | (Some("am"), _) if words[0] == "am" => Some(("am".into(), 1)),
        (Some("a"), Some("m")) => Some(("am".into(), 2)),
        (Some("p"), Some("m")) => Some(("pm".into(), 2)),
        (Some("pm"), _) => Some(("pm".into(), 1)),
        _ => None,
    }
}

/// Spoken numbers beside a clock time or a percent become digits. Anything else is left exactly as said.
pub fn numbers_and_times(text: &str) -> String {
    let tokens: Vec<&str> = text.split(' ').collect();
    let lower: Vec<String> = tokens.iter().map(|t| t.trim_matches(|c: char| !c.is_alphanumeric()).to_lowercase()).collect();
    let mut out: Vec<String> = Vec::new();
    let mut i = 0;
    while i < tokens.len() {
        let rest = &lower[i..];
        // "<hour> [<minutes>] am/pm"
        if let Some((hour, n1)) = number(rest).filter(|(h, _)| (1..=12).contains(h)) {
            let after = &rest[n1..];
            // minutes: "thirty", "forty five", "fifteen", "o five", "oh five"
            let (minute, n2) = match after.first().map(String::as_str) {
                Some("oh") | Some("o") => match after.get(1).and_then(|w| unit(w)).filter(|u| (1..=9).contains(u)) {
                    Some(u) => (Some(u), 2),
                    None => (None, 0),
                },
                _ => match number(after) {
                    Some((m, n)) if m >= 10 && m <= 59 && ampm(&after[n..]).is_some() => (Some(m), n),
                    _ => (None, 0),
                },
            };
            if let Some((suffix, n3)) = ampm(&after[n2..]) {
                let used = n1 + n2 + n3;
                let trailing: String = tokens[i + used - 1].chars().rev().take_while(|c| !c.is_alphanumeric()).collect::<Vec<_>>().into_iter().rev().collect();
                let time = match minute {
                    Some(m) => format!("{hour}:{m:02} {suffix}"),
                    None => format!("{hour} {suffix}"),
                };
                out.push(format!("{time}{trailing}"));
                i += used;
                continue;
            }
        }
        // "<number> percent"
        if let Some((n, used)) = number(rest)
            && rest.get(used).map(String::as_str) == Some("percent")
        {
            let trailing: String = tokens[i + used].chars().rev().take_while(|c| !c.is_alphanumeric()).collect::<Vec<_>>().into_iter().rev().collect();
            out.push(format!("{n}%{trailing}"));
            i += used + 1;
            continue;
        }
        out.push(tokens[i].to_string());
        i += 1;
    }
    out.join(" ")
}

/// Names the person uses: capitalised words from his memory lines (not at the start of a sentence) and the lines of
/// vocabulary.txt, at most 12, newest memory first.
pub fn vocab_words(memory_lines: &[String], file_text: &str) -> Vec<String> {
    const COMMON: &[&str] = &["Correction", "Jarvis", "He", "She", "They", "When", "His", "Her", "The", "Always", "Never", "Use", "Prefers", "Likes", "Wants", "Monday", "Tuesday",
        "Wednesday", "Thursday", "Friday", "Saturday", "Sunday", "January", "February", "March", "April", "June", "July", "August", "September", "October", "November", "December",
        "Windows", "Chrome", "Google", "Claude"];
    let mut out: Vec<String> = Vec::new();
    for line in file_text.lines().map(str::trim).filter(|l| !l.is_empty() && l.len() <= 30) {
        if !out.iter().any(|o| o.eq_ignore_ascii_case(line)) {
            out.push(line.to_string());
        }
    }
    for line in memory_lines.iter().rev() {
        let words: Vec<&str> = line.split(|c: char| !c.is_alphanumeric() && c != '\'').filter(|w| !w.is_empty()).collect();
        for (i, w) in words.iter().enumerate() {
            let sentence_start = i == 0 || line.contains(&format!(". {w}"));
            if w.len() >= 3 && w.chars().next().is_some_and(char::is_uppercase) && !sentence_start && !COMMON.contains(w) && !out.iter().any(|o| o.eq_ignore_ascii_case(w)) {
                out.push((*w).to_string());
            }
        }
    }
    out.truncate(12);
    out
}

/// A word one letter away from a name the person uses is that name ("Bondy" for "Bondi"). Short words and exact words stay.
pub fn fix_vocab(text: &str, vocab: &[String]) -> String {
    text.split(' ')
        .map(|tok| {
            let core: String = tok.trim_matches(|c: char| !c.is_alphanumeric()).to_string();
            if core.chars().count() < 5 || !core.chars().all(char::is_alphabetic) {
                return tok.to_string();
            }
            let lc = core.to_lowercase();
            for v in vocab {
                let vl = v.to_lowercase();
                if vl.chars().count() >= 5 && vl != lc && vl.chars().next() == lc.chars().next() && crate::correct::edit_distance(&vl, &lc) == 1 {
                    return tok.replacen(&core, v, 1);
                }
            }
            tok.to_string()
        })
        .collect::<Vec<_>>()
        .join(" ")
}

/// The whole tidy for a dictated message.
pub fn dictation(said: &str, vocab: &[String]) -> String {
    let t = strip_fillers(said);
    let t = spoken_punctuation(&t);
    let t = numbers_and_times(&t);
    let t = fix_vocab(&t, vocab);
    t.replace(['\u{2014}', '\u{2013}'], ", ")
}

/// The speech model's prompt with the person's names added at the end (whisper keeps the LAST 224 prompt tokens, and the base
/// hint is already 221), so the same number of characters is dropped from the front: whole sentences from the fourth on.
pub fn hint_with_vocab(base: &str, vocab: &[String]) -> String {
    if vocab.is_empty() {
        return base.to_string();
    }
    let add = format!(" {}.", vocab.join(", "));
    let sentences: Vec<&str> = base.split_inclusive(". ").collect();
    let mut kept: Vec<&str> = sentences.clone();
    let mut len = base.len() + add.len();
    let mut at = 3.min(kept.len());
    while len > base.len() && at < kept.len().saturating_sub(1) {
        len -= kept[at].len();
        kept.remove(at);
    }
    format!("{}{}", kept.concat().trim_end(), add)
}

/// The prompt in use now: the base plus his names. Read fresh, so a correction counts on the next sentence.
pub fn current_hint(base: &str) -> String {
    let memory = crate::models::brain::memory_lines();
    let file = std::env::var_os("USERPROFILE")
        .map(|h| std::path::PathBuf::from(h).join(".config").join("jarvis").join("vocabulary.txt"))
        .and_then(|p| std::fs::read_to_string(p).ok())
        .unwrap_or_default();
    hint_with_vocab(base, &vocab_words(&memory, &file))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn polish_fillers_go_and_the_sentence_stays() {
        assert_eq!(strip_fillers("Um, open Chrome"), "Open Chrome");
        assert_eq!(strip_fillers("Tell Jon, uh, that we are closed, um, on Friday."), "Tell Jon, that we are closed, on Friday.");
        assert_eq!(strip_fillers("open chrome"), "open chrome");
        // real words that look like fillers stay
        assert_eq!(strip_fillers("Open the umbrella shop and the herm page"), "Open the umbrella shop and the herm page");
        assert_eq!(strip_fillers("Hmm, what is the weather"), "What is the weather");
    }

    #[test]
    fn polish_spoken_punctuation() {
        assert_eq!(spoken_punctuation("Hi Sam comma dinner is at five full stop see you there"), "Hi Sam, dinner is at five. See you there");
        assert_eq!(spoken_punctuation("are you free question mark"), "Are you free?");
        assert_eq!(spoken_punctuation("thanks new paragraph Jon"), "Thanks\n\nJon");
        assert_eq!(spoken_punctuation("see you then period"), "See you then.");
        assert_eq!(spoken_punctuation("the commas and colonel stay"), "The commas and colonel stay");
        assert_eq!(spoken_punctuation("a period of rest is fine"), "A period of rest is fine");
        assert!(!spoken_punctuation("great exclamation mark").contains('!'), "no exclamation marks");
    }

    #[test]
    fn polish_numbers_and_times() {
        assert_eq!(numbers_and_times("see you at three thirty pm tomorrow"), "see you at 3:30 pm tomorrow");
        assert_eq!(numbers_and_times("meet at five pm."), "meet at 5 pm.");
        assert_eq!(numbers_and_times("at nine a m on Friday"), "at 9 am on Friday");
        assert_eq!(numbers_and_times("at ten o five am"), "at 10:05 am");
        assert_eq!(numbers_and_times("twelve forty five pm"), "12:45 pm");
        assert_eq!(numbers_and_times("it went up twenty five percent"), "it went up 25%");
        // numbers with no time or percent stay as said
        assert_eq!(numbers_and_times("I need three tickets and five chairs"), "I need three tickets and five chairs");
        assert_eq!(numbers_and_times("a hundred and one"), "a hundred and one");
    }

    #[test]
    fn polish_names_he_uses_fix_near_misses() {
        let memory = vec!["When he said \"weather in Manly\" he meant Bondi, not Manly.".to_string(), "He works with Madi and Steve at Vantage.".to_string()];
        let v = vocab_words(&memory, "Coogee\nVantage\n");
        assert!(v.contains(&"Coogee".to_string()) && v.contains(&"Bondi".to_string()) && v.contains(&"Madi".to_string()), "{v:?}");
        assert!(!v.contains(&"He".to_string()) && !v.contains(&"When".to_string()), "{v:?}");
        assert_eq!(fix_vocab("the Bondy office and Coogie beach", &v), "the Bondi office and Coogee beach");
        assert_eq!(fix_vocab("the bond office", &v), "the bond office", "short or distant words stay");
        assert_eq!(fix_vocab("Bondi stays", &v), "Bondi stays");
    }

    #[test]
    fn polish_hint_gets_the_names_without_growing() {
        let base = "Jarvis. Open Claude. Open Claude Duet. Close tab. Close two tabs. Reopen the tabs. New tab. Next tab. Open Chrome, Edge, Outlook. Weather in Bondi Beach, Coogee, Manly.";
        let v = vec!["Madi".to_string(), "Steve".to_string()];
        let h = hint_with_vocab(base, &v);
        assert!(h.len() <= base.len(), "{} > {}", h.len(), base.len());
        assert!(h.starts_with("Jarvis. Open Claude. Open Claude Duet.") && h.ends_with("Madi, Steve."), "{h}");
        assert!(h.contains("Weather in Bondi Beach"), "{h}");
        assert_eq!(hint_with_vocab(base, &[]), base);
    }

    #[test]
    fn polish_dictation_end_to_end_and_no_dashes() {
        let v = vec!["Bondi".to_string()];
        let out = dictation("Um, hi Sam comma I will be at the Bondy office at three thirty pm full stop it went up ten percent", &v);
        assert_eq!(out, "Hi Sam, I will be at the Bondi office at 3:30 pm. It went up 10%");
        assert!(!dictation("fine \u{2014} thanks", &v).contains('\u{2014}'));
    }
}
