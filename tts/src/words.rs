//! Make every word speakable before Kokoro sees it. Kokoro (sherpa-onnx 2.0.4) only knows words in its word lists and
//! silently SKIPS the rest ("OOV word skipped"), so "Jarvis", "Xero" or "3:30" would vanish from a sentence.
//! Numbers and times become words, short capitals are spelled (GST), our own words come from EXTRA, and any other
//! unknown word is built from known parts (gmail -> g mail) or spelled.
use std::collections::HashSet;

/// Lexicon lines for words Jarvis says that the word lists lack (British phonemes, same symbols as the lists).
pub const EXTRA: &str = "jarvis ʤ ˈ ɑ ː v ɪ s\nxero z ˈ ɪ ə ɹ Q\ngmail ʤ ˈ i ː m A l\n";

const ONES: [&str; 20] = [
    "zero", "one", "two", "three", "four", "five", "six", "seven", "eight", "nine", "ten", "eleven", "twelve", "thirteen",
    "fourteen", "fifteen", "sixteen", "seventeen", "eighteen", "nineteen",
];
const TENS: [&str; 10] = ["", "", "twenty", "thirty", "forty", "fifty", "sixty", "seventy", "eighty", "ninety"];

pub fn number(n: u64) -> String {
    match n {
        0..=19 => ONES[n as usize].to_owned(),
        20..=99 => {
            let t = TENS[(n / 10) as usize];
            if n % 10 == 0 { t.to_owned() } else { format!("{t} {}", ONES[(n % 10) as usize]) }
        }
        100..=999 => {
            let r = n % 100;
            let h = format!("{} hundred", ONES[(n / 100) as usize]);
            if r == 0 { h } else { format!("{h} and {}", number(r)) }
        }
        1000..=999_999 => {
            let r = n % 1000;
            let t = format!("{} thousand", number(n / 1000));
            if r == 0 { t } else if r < 100 { format!("{t} and {}", number(r)) } else { format!("{t} {}", number(r)) }
        }
        1_000_000..=999_999_999 => {
            let r = n % 1_000_000;
            let m = format!("{} million", number(n / 1_000_000));
            if r == 0 { m } else { format!("{m} {}", number(r)) }
        }
        _ => n.to_string().chars().filter_map(|c| c.to_digit(10)).map(|d| ONES[d as usize]).collect::<Vec<_>>().join(" "),
    }
}

/// "3:30" -> "three thirty", "9:05" -> "nine oh five", "10:00" -> "ten o'clock".
fn time(h: u64, m: u64) -> String {
    match m {
        0 => format!("{} o'clock", number(h)),
        1..=9 => format!("{} oh {}", number(h), number(m)),
        _ => format!("{} {}", number(h), number(m)),
    }
}

fn digits_to_words(core: &str) -> Option<String> {
    let (pre, rest) = match core.strip_prefix('$') { Some(r) => ("", r), None => ("", core) };
    let dollars = core.starts_with('$');
    let (body, suffix) = if let Some(b) = rest.strip_suffix('%') { (b, " percent") } else { (rest, "") };
    let mut lower = body.to_lowercase();
    let mut ampm = "";
    for s in ["am", "pm"] {
        if lower.ends_with(s) && lower.len() > 2 {
            ampm = s;
            lower.truncate(lower.len() - 2);
        }
    }
    let ampm_words = match ampm { "am" => " a m", "pm" => " p m", _ => "" };
    if let Some((h, m)) = lower.split_once(':')
        && let (Ok(h), Ok(m)) = (h.parse::<u64>(), m.parse::<u64>())
        && m < 60
    {
        return Some(format!("{pre}{}{ampm_words}", time(h, m)));
    }
    // Australian time written with a dot ("6.30pm" -> "six thirty p m"), only when am/pm is present and the
    // minute is two digits, so plain decimals ("3.14", "6.5pm") stay decimals. Without this, "6.30pm" fell into
    // the decimal branch below and was read "six point three zero" with the am/pm dropped (Joel 23 Dec 2026).
    if !ampm.is_empty()
        && let Some((hs, ms)) = lower.split_once('.')
        && ms.len() == 2
        && let (Ok(h), Ok(m)) = (hs.parse::<u64>(), ms.parse::<u64>())
        && h < 24 && m < 60
    {
        return Some(format!("{pre}{}{ampm_words}", time(h, m)));
    }
    let clean: String = lower.chars().filter(|c| *c != ',').collect();
    if let Some((a, b)) = clean.split_once('.')
        && let Ok(a) = a.parse::<u64>()
        && !b.is_empty()
        && b.chars().all(|c| c.is_ascii_digit())
    {
        if dollars && b.len() == 2 {
            let c: u64 = b.parse().unwrap_or(0);
            return Some(if c == 0 { format!("{} dollars", number(a)) } else { format!("{} dollars {}", number(a), number(c)) });
        }
        let frac = b.chars().filter_map(|c| c.to_digit(10)).map(|d| ONES[d as usize]).collect::<Vec<_>>().join(" ");
        return Some(format!("{} point {frac}{suffix}", number(a)));
    }
    if let Ok(n) = clean.parse::<u64>() {
        let w = number(n);
        return Some(if dollars { format!("{w} dollars") } else { format!("{w}{suffix}{ampm_words}") });
    }
    // 1st 2nd 3rd 4th ... and 2026-style mixes: read the digits, keep the letters
    if clean.chars().any(|c| c.is_ascii_digit()) {
        let mut out = Vec::new();
        let mut num = String::new();
        let mut word = String::new();
        for ch in clean.chars() {
            if ch.is_ascii_digit() {
                if !word.is_empty() { out.push(std::mem::take(&mut word)); }
                num.push(ch);
            } else {
                if !num.is_empty() { out.push(number(num.parse().unwrap_or(0))); num.clear(); }
                word.push(ch);
            }
        }
        if !num.is_empty() { out.push(number(num.parse().unwrap_or(0))); }
        if !word.is_empty() { out.push(word); }
        let ord = |w: &str| match w { "st" | "nd" | "rd" | "th" => true, _ => false };
        if out.len() == 2 && ord(&out[1]) {
            return Some(ordinal(&out[0]));
        }
        return Some(out.join(" "));
    }
    None
}

fn ordinal(w: &str) -> String {
    let (head, last) = match w.rsplit_once(' ') { Some((h, l)) => (format!("{h} "), l), None => (String::new(), w) };
    let o = match last {
        "one" => "first".to_owned(), "two" => "second".to_owned(), "three" => "third".to_owned(), "five" => "fifth".to_owned(),
        "eight" => "eighth".to_owned(), "nine" => "ninth".to_owned(), "twelve" => "twelfth".to_owned(),
        l if l.ends_with('y') => format!("{}ieth", &l[..l.len() - 1]),
        l => format!("{l}th"),
    };
    format!("{head}{o}")
}

/// Split an unknown word into known words (fewest pieces, a single letter allowed); None if it cannot be done in 3.
fn split_known(w: &str, known: &HashSet<String>) -> Option<Vec<String>> {
    let c: Vec<char> = w.chars().collect();
    let n = c.len();
    let mut best: Vec<Option<(usize, usize)>> = vec![None; n + 1]; // (pieces, from)
    best[0] = Some((0, 0));
    for i in 0..n {
        let Some((k, _)) = best[i] else { continue };
        for j in (i + 1)..=n {
            let piece: String = c[i..j].iter().collect();
            if known.contains(&piece) && best[j].is_none_or(|(b, _)| k + 1 < b) {
                best[j] = Some((k + 1, i));
            }
        }
    }
    let (k, _) = best[n]?;
    if k > 3 {
        return None;
    }
    let mut out = Vec::new();
    let mut j = n;
    while j > 0 {
        let (_, i) = best[j]?;
        out.push(c[i..j].iter().collect());
        j = i;
    }
    out.reverse();
    Some(out)
}

fn spell(w: &str) -> String {
    w.chars().filter(|c| c.is_alphabetic()).map(|c| c.to_lowercase().to_string()).collect::<Vec<_>>().join(" ")
}

/// Text with every word made speakable.
pub fn speakable(text: &str, known: &HashSet<String>) -> String {
    let mut out = Vec::new();
    for tok in text.split_whitespace() {
        let start = tok.find(|c: char| c.is_alphanumeric() || c == '$').unwrap_or(tok.len());
        let end = tok.rfind(|c: char| c.is_alphanumeric() || c == '%').map_or(start, |e| e + tok[e..].chars().next().map_or(1, |c| c.len_utf8()));
        if start >= end {
            out.push(tok.to_owned());
            continue;
        }
        let (lead, core, trail) = (&tok[..start], &tok[start..end], &tok[end..]);
        let fixed = if let Some(w) = core.chars().any(|c| c.is_ascii_digit()).then(|| digits_to_words(core)).flatten() {
            w
        } else {
            core.split('-').map(|part| word(part, known)).collect::<Vec<_>>().join(" ")
        };
        out.push(format!("{lead}{fixed}{trail}"));
    }
    out.join(" ")
}

fn word(part: &str, known: &HashSet<String>) -> String {
    let lower = part.to_lowercase();
    let base = lower.trim_end_matches("'s").trim_end_matches('’');
    if part.is_empty() || known.is_empty() || known.contains(&lower) || !part.chars().all(|c| c.is_alphabetic() || c == '\'' || c == '’') {
        return part.to_owned();
    }
    if known.contains(base) {
        // "Jarvis's": the lists lack the possessive form, so say the word itself rather than lose it.
        return base.to_owned();
    }
    if part.len() <= 5 && part.chars().all(|c| c.is_uppercase()) {
        return spell(part);
    }
    if let Some(pieces) = split_known(base, known) {
        return pieces.join(" ");
    }
    spell(part)
}

/// What EVERY voice engine is given (FIX-CLASS spoken-text-fixed-in-one-engine: Joel 23 Dec 2026 heard "6.30" read as a
/// decimal on the stand-in voice, which the 1.6.52 fix never reached): dot times become colon times and units become words.
/// OWNER: speech.rs TEST: cargo test --lib every_voice_
pub fn plain(text: &str) -> String {
    const CUES: [&str; 8] = ["at", "by", "until", "till", "before", "around", "from", "for"];
    const NOT_TIME: [&str; 14] = ["m", "metre", "metres", "meter", "meters", "km", "mm", "cm", "percent", "million", "billion", "dollars", "degrees", "hours"];
    const AFTER: [&str; 8] = ["am", "pm", "a.m", "p.m", "o'clock", "today", "tonight", "tomorrow"];
    let toks: Vec<&str> = text.split_whitespace().collect();
    let bare = |t: &str| t.trim_matches(|c: char| !c.is_alphanumeric() && c != '%').to_lowercase();
    let mut out: Vec<String> = Vec::with_capacity(toks.len());
    for (i, tok) in toks.iter().enumerate() {
        let core = tok.trim_matches(|c: char| !c.is_ascii_alphanumeric() && c != '$' && c != '%' && c != '°');
        let prev = if i > 0 { bare(toks[i - 1]) } else { String::new() };
        // Punctuation after the time ends the phrase: "for 6.30, so" has no unit following it.
        let ends = tok.ends_with([',', '.', ';', ':', '!', '?']);
        let next = toks.get(i + 1).map(|t| bare(t)).unwrap_or_default();
        let lower = core.to_lowercase();
        let (digits, half) = ["am", "pm"].iter().find_map(|s| lower.strip_suffix(s).map(|d| (d.to_owned(), *s))).unwrap_or((lower.clone(), ""));
        let mut fixed = None;
        if let Some((h, m)) = digits.split_once('.')
            && m.len() == 2
            && h.len() <= 2
            && let (Ok(hn), Ok(mn)) = (h.parse::<u64>(), m.parse::<u64>())
            && hn < 24
            && mn < 60
            && (!half.is_empty()
                || (!ends && AFTER.contains(&next.as_str()))
                || (CUES.contains(&prev.as_str()) && hn >= 1 && mn % 5 == 0 && (ends || !NOT_TIME.contains(&next.as_str()))))
        {
            fixed = Some(format!("{h}:{m}{half}"));
        }
        if fixed.is_none() {
            let after_number = prev.chars().last().is_some_and(|c| c.is_ascii_digit());
            let split = core.find(|c: char| !(c.is_ascii_digit() || c == '.' || c == ',' || c == '-')).unwrap_or(core.len());
            let (num, unit) = core.split_at(split);
            let word = match unit {
                "km/h" | "kph" | "km/hr" => Some("kilometres an hour"),
                "°C" | "°c" => Some("degrees"),
                "°" => Some("degrees"),
                "mm" => Some("millimetres"),
                "cm" => Some("centimetres"),
                "km" => Some("kilometres"),
                "kts" => Some("knots"),
                _ => None,
            };
            if let Some(word) = word
                && (!num.is_empty() || after_number || unit.contains('/') || unit.starts_with('°'))
            {
                fixed = Some(if num.is_empty() { word.to_owned() } else { format!("{num} {word}") });
            }
        }
        out.push(match fixed {
            Some(f) => tok.replacen(core, &f, 1),
            None => (*tok).to_owned(),
        });
    }
    out.join(" ")
}

/// Every word in the given lexicon files (first column, lowercased).
pub fn load_known(files: &[std::path::PathBuf]) -> HashSet<String> {
    let mut set = HashSet::new();
    for f in files {
        if let Ok(s) = std::fs::read_to_string(f) {
            for l in s.lines() {
                if let Some(w) = l.split_whitespace().next() {
                    set.insert(w.to_lowercase());
                }
            }
        }
    }
    for l in EXTRA.lines() {
        if let Some(w) = l.split_whitespace().next() {
            set.insert(w.to_owned());
        }
    }
    set
}

#[cfg(test)]
mod tests {
    use super::*;
    fn k() -> HashSet<String> {
        ["good", "evening", "sir", "mail", "what", "app", "shows", "invoices", "at", "the", "g", "is", "s", "a", "your"].iter().map(|s| s.to_string()).collect()
    }
    #[test]
    fn every_voice_gets_times_and_units_as_words() {
        // The lines Jarvis really said to Joel on 23 Dec 2026, and two other subjects.
        assert_eq!(plain("Checking Bondi for 6.30 tomorrow."), "Checking Bondi for 6:30 tomorrow.");
        assert_eq!(plain("clear at 6.30, sir"), "clear at 6:30, sir");
        assert_eq!(plain("unconfirmed for 6.30, so ask"), "unconfirmed for 6:30, so ask");
        assert_eq!(plain("19 degrees, 24 km/h westerly"), "19 degrees, 24 kilometres an hour westerly");
        assert_eq!(plain("Your meeting is 2.15 pm."), "Your meeting is 2:15 pm.");
        assert_eq!(plain("The flight leaves at 11.45."), "The flight leaves at 11:45.");
        assert_eq!(plain("about 12mm of rain, 21°C"), "about 12 millimetres of rain, 21 degrees");
        assert_eq!(plain("it is 8 km away"), "it is 8 kilometres away");
        // Decimals, money and versions stay as they are.
        for same in ["pi is 3.14", "a swell of 3.9 metres", "for 2.50 metres", "it costs $6.30 today", "version 1.6.54 is out", "up 4.25 percent"] {
            assert_eq!(plain(same), same);
        }
    }

    #[test]
    fn numbers_times_money_caps_unknown_words() {
        let k = k();
        assert_eq!(speakable("at 3:30pm.", &k), "at three thirty p m.");
        // Australian dot-time (Joel 23 Dec 2026): "6.30am" must be a time, not "six point three zero".
        assert_eq!(speakable("at 6.30am.", &k), "at six thirty a m.");
        assert_eq!(speakable("at 9.05pm", &k), "at nine oh five p m");
        assert_eq!(speakable("10.00am", &k), "ten o'clock a m");
        // No am/pm: a plain decimal stays a decimal, not a time.
        assert_eq!(speakable("3.14", &k), "three point one four");
        assert_eq!(speakable("at 9:05", &k), "at nine oh five");
        assert_eq!(speakable("12 invoices", &k), "twelve invoices");
        assert_eq!(speakable("$1,250.50", &k), "one thousand two hundred and fifty dollars fifty");
        assert_eq!(speakable("45%", &k), "forty five percent");
        assert_eq!(speakable("the 21st", &k), "the twenty first");
        assert_eq!(speakable("GST", &k), "g s t");
        assert_eq!(speakable("whatsapp", &k), "what s app");
        assert_eq!(speakable("Good evening, sir.", &k), "Good evening, sir.");
        assert_eq!(number(2026), "two thousand and twenty six");
        assert_eq!(number(115), "one hundred and fifteen");
    }
}
