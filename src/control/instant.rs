//! Recognizes exact local commands and hands their updates to the control gate.
use url::Url;

use super::{Action, ControlError, NormPoint, ResultMsg, Target, Update, native, work};
use crate::desktop::{Primitive, Receipt, WindowInfo};
use tokio::time::Instant;

/// Only called by the owner after normal submission and any required review.
/// These targets are already known. Neither grounding nor model verification is needed.
pub(super) async fn execute(
    work: &mut work::Work,
    update: Update,
) -> Result<ResultMsg, ControlError> {
    let receipt = match update {
        Update::Ready(Action::Scroll {
            target: Target::Point(target),
            delta,
        }) => {
            let before = work.before().await?;
            work.apply(before.observation_id, Primitive::Scroll { target, delta })
                .await?
        }
        Update::Ready(Action::Key { chord }) => {
            let before = work.capture(work.capture_request.clone()).await?;
            if !is_browser(before.active_window.as_ref()) {
                return Ok(ResultMsg::Failed(
                    "Focused window is no longer a browser".into(),
                ));
            }
            work.apply(before.observation_id, Primitive::Key { chord })
                .await?
        }
        Update::SemanticAction { intent, target, .. } if opens(&intent) => {
            let before = work.before().await?;
            let started_at = Instant::now();
            work.wait(native::launch(&intent, &target)).await?;
            if intent == "open_url" {
                // Recorded like Claude's own open_url, so the same page is not opened again.
                let title = before.active_window.as_ref().map(|w| w.title.as_str());
                for url in native::urls(&target) {
                    super::pages::opened(url, title, None);
                }
            }
            Receipt {
                observation_id: before.observation_id,
                started_at,
                completed_at: Instant::now(),
            }
        }
        _ => {
            return Err(ControlError::InvalidRequest(
                "Unsupported local command".into(),
            ));
        }
    };
    Ok(work::executed(receipt, None))
}

/// The named actions `parse` returns that need no grounding: `execute` runs each one.
fn opens(intent: &str) -> bool {
    matches!(intent, "open_url" | "launch_app")
}

pub(super) fn parse(text: &str) -> Option<Update> {
    let text = text.trim();
    if text.is_empty() || text.chars().count() > 80 {
        return None;
    }
    // Jarvis 1.2.0 reflexes (Joel 18 Dec 2026 9:20pm yes): a clear "go to X on Instagram" style command opens its
    // direct link at once, with no Claude round trip. Anything less clear goes to Claude as before.
    if let Some(app) = reflex_app(text) {
        return Some(Update::SemanticAction {
            intent: "launch_app".into(),
            target: app,
            expected_effect: "Open app".into(),
        });
    }
    if let Some(url) = reflex_url(text) {
        return Some(Update::SemanticAction {
            intent: "open_url".into(),
            target: url,
            expected_effect: "Open URL".into(),
        });
    }
    let lower = text.to_ascii_lowercase();
    if [" and ", " then ", "然后", "接着", "并且", ";", "，", ","]
        .iter()
        .any(|connector| lower.contains(connector))
    {
        return None;
    }
    if lower.starts_with("open ") {
        return open_url(text["open ".len()..].trim());
    }

    let phrase = lower.split_ascii_whitespace().collect::<Vec<_>>().join(" ");
    let phrase = phrase.trim_end_matches(['.', '!', '。', '！']);
    if let Some(change) = crate::overlay::drawing::parse_style_phrase(phrase) {
        return Some(Update::Ready(Action::Style(change)));
    }
    let action = match phrase {
        "clear" | "clear screen" | "clear annotations" | "clear overlay" | "清除标注"
        | "清空标注" => Action::Clear,
        p if crate::overlay::drawing::is_clear_phrase(p) => Action::Clear,
        _ => Action::Scroll {
            target: Target::Point(NormPoint { x: 0.5, y: 0.5 }),
            delta: scroll_delta(phrase)?,
        },
    };
    Some(Update::Ready(action))
}

pub(super) fn parse_browser(text: &str, active_window: Option<&WindowInfo>) -> Option<Update> {
    if !is_browser(active_window) {
        return None;
    }
    browser_chord(text).map(|chord| Update::Ready(Action::Key { chord }))
}

/// A tab phrase that runs instantly in a browser instead of going to the brain.
pub(super) fn browser_chord(text: &str) -> Option<Vec<String>> {
    if text.trim().chars().count() > 80 {
        return None;
    }
    let phrase = text
        .to_ascii_lowercase()
        .split_ascii_whitespace()
        .collect::<Vec<_>>()
        .join(" ");
    Some(match phrase.trim_end_matches(['.', '!', '。', '！']) {
        "next tab" | "下一个标签页" => vec!["Ctrl".into(), "Tab".into()],
        "previous tab" | "prev tab" | "上一个标签页" => {
            vec!["Ctrl".into(), "Shift".into(), "Tab".into()]
        }
        _ => return None,
    })
}

/// Words around a command that carry no meaning: "Jarvis, please go to ..." is "go to ...".
fn reflex_words(text: &str) -> Option<Vec<String>> {
    let lower = text.to_lowercase();
    let mut words: Vec<String> = lower
        .split(|c: char| c.is_whitespace() || matches!(c, ',' | '!' | '?'))
        .map(|w| w.trim_matches(|c: char| matches!(c, '.' | '"' | '\'' | '“' | '”')).to_owned())
        .filter(|w| !w.is_empty())
        .collect();
    loop {
        let before = words.len();
        for lead in [&["hey"][..], &["ok"], &["okay"], &["jarvis"], &["javi's"], &["javis"], &["please"], &["can", "you"], &["could", "you"], &["will", "you"], &["just"]] {
            if words.len() > lead.len() && words.iter().zip(lead.iter()).all(|(w, l)| w == l) {
                words.drain(..lead.len());
            }
        }
        if words.last().is_some_and(|w| w == "please" || w == "jarvis" || w == "javi's" || w == "javis") {
            words.pop();
        }
        if words.len() == before {
            break;
        }
    }
    // Jarvis 1.5.1 speed (Joel 19 Dec 2026: "find any ways to speed this up"; Suite K12 sent "Open a new tab and go
    // to Wikipedia.org" to Claude, 3-4 s): open_url always opens its own new tab, so "open a new tab and ..." and
    // "... in a new tab" add nothing and the rest is still a one-step reflex.
    for lead in [&["open", "a", "new", "tab", "and"][..], &["open", "new", "tab", "and"], &["new", "tab", "and"], &["open", "a", "new", "tab", "then"], &["in", "a", "new", "tab"], &["in", "new", "tab"]] {
        if words.len() > lead.len() && words.iter().zip(lead.iter()).all(|(w, l)| w == l) {
            words.drain(..lead.len());
            break;
        }
    }
    for tail in [&["in", "a", "new", "tab"][..], &["in", "new", "tab"], &["on", "a", "new", "tab"]] {
        if words.len() > tail.len() + 1 && words[words.len() - tail.len()..].iter().zip(tail.iter()).all(|(w, l)| w == l) {
            words.truncate(words.len() - tail.len());
            break;
        }
    }
    // A command with two parts ("... and send it", "... then ...") is Claude's to plan.
    if words.iter().any(|w| matches!(w.as_str(), "and" | "then" | "after" | "but" | "if")) {
        return None;
    }
    (!words.is_empty()).then_some(words)
}

/// "wikipedia.org", "www.abc.net.au", "wikipedia dot org" -> https link; None for anything that is not plainly a
/// web address (file names like report.pdf, more than one word that is not "dot").
fn spoken_domain(words: &[String]) -> Option<String> {
    const TLDS: [&str; 18] = ["com", "org", "net", "au", "io", "ai", "co", "edu", "gov", "uk", "nz", "app", "dev", "tv", "me", "info", "us", "ca"];
    let mut host = String::new();
    for (i, w) in words.iter().enumerate() {
        if i % 2 == 1 {
            if w != "dot" {
                return None;
            }
            host.push('.');
        } else {
            host.push_str(w);
        }
    }
    if words.len() % 2 == 0 || !host.contains('.') || host.starts_with('.') || host.ends_with('.') || host.contains("..") {
        return None;
    }
    if !host.chars().all(|c| c.is_ascii_alphanumeric() || c == '.' || c == '-') {
        return None;
    }
    let tld = host.rsplit('.').next()?;
    TLDS.contains(&tld).then(|| format!("https://{host}/"))
}

fn query(words: &[String]) -> String {
    url::form_urlencoded::byte_serialize(words.join(" ").as_bytes()).collect()
}

/// A profile name said aloud ("Mr. Beast", "taylor swift") as the handle sites use ("mrbeast"). Only short,
/// plain names count; anything else goes to Claude.
fn handle(words: &[String]) -> Option<String> {
    if words.is_empty() || words.len() > 3 {
        return None;
    }
    let joined: String = words.concat().chars().filter(|c| c.is_ascii_alphanumeric() || matches!(c, '_' | '.')).collect();
    let joined = joined.trim_start_matches('@').to_owned();
    (joined.len() >= 2 && joined.len() <= 30 && words.concat().chars().all(|c| c.is_ascii_alphanumeric() || matches!(c, '_' | '.' | '@')))
        .then_some(joined)
}

/// Site said aloud -> (home page, profile link builder, search link builder).
fn site(name: &str) -> Option<(&'static str, Option<fn(&str) -> String>, Option<fn(&str) -> String>)> {
    Some(match name {
        "instagram" | "insta" | "ig" => (
            "https://www.instagram.com/",
            Some(|h| format!("https://www.instagram.com/{h}/")),
            Some(|q| format!("https://www.instagram.com/explore/search/keyword/?q={q}")),
        ),
        "youtube" => (
            "https://www.youtube.com/",
            None,
            Some(|q| format!("https://www.youtube.com/results?search_query={q}")),
        ),
        "tiktok" => (
            "https://www.tiktok.com/",
            Some(|h| format!("https://www.tiktok.com/@{h}")),
            Some(|q| format!("https://www.tiktok.com/search?q={q}")),
        ),
        "twitter" | "x" => (
            "https://x.com/",
            Some(|h| format!("https://x.com/{h}")),
            Some(|q| format!("https://x.com/search?q={q}")),
        ),
        "facebook" => (
            "https://www.facebook.com/",
            None,
            Some(|q| format!("https://www.facebook.com/search/top?q={q}")),
        ),
        "google" => ("https://www.google.com/", None, Some(|q| format!("https://www.google.com/search?q={q}"))),
        "maps" | "google maps" => (
            "https://www.google.com/maps",
            None,
            Some(|q| format!("https://www.google.com/maps/search/{q}")),
        ),
        "gmail" | "my email" | "my emails" | "email" => ("https://mail.google.com/", None, None),
        "linkedin" => (
            "https://www.linkedin.com/",
            None,
            Some(|q| format!("https://www.linkedin.com/search/results/all/?keywords={q}")),
        ),
        "reddit" => ("https://www.reddit.com/", None, Some(|q| format!("https://www.reddit.com/search/?q={q}"))),
        "amazon" => ("https://www.amazon.com.au/", None, Some(|q| format!("https://www.amazon.com.au/s?k={q}"))),
        "netflix" => ("https://www.netflix.com/", None, Some(|q| format!("https://www.netflix.com/search?q={q}"))),
        "spotify" => ("https://open.spotify.com/", None, Some(|q| format!("https://open.spotify.com/search/{q}"))),
        "chatgpt" => ("https://chatgpt.com/", None, None),
        "claude" => ("https://claude.ai/", None, None),
        "discord" => ("https://discord.com/app", None, None),
        "whatsapp" | "whats app" => ("https://web.whatsapp.com/", None, None),
        "calendar" | "google calendar" | "my calendar" => ("https://calendar.google.com/", None, None),
        "google drive" | "drive" | "my drive" => ("https://drive.google.com/", None, None),
        "wikipedia" => (
            "https://www.wikipedia.org/",
            None,
            Some(|q| format!("https://en.wikipedia.org/w/index.php?search={q}")),
        ),
        "github" => ("https://github.com/", None, Some(|q| format!("https://github.com/search?q={q}"))),
        _ => return None,
    })
}

/// The site at the end of a word list ("... on google maps"), longest name first.
fn split_site(words: &[String]) -> Option<(&[String], &'static str, Option<fn(&str) -> String>, Option<fn(&str) -> String>)> {
    for n in [2, 1] {
        if words.len() >= n {
            let name = words[words.len() - n..].join(" ");
            if let Some((home, profile, search)) = site(&name) {
                return Some((&words[..words.len() - n], home, profile, search));
            }
        }
    }
    None
}

/// The app named in a bare "open X" / "launch X" / "switch to X" command, when X is an installed app.
pub(super) fn app_words(text: &str) -> Option<String> {
    let words = reflex_words(text)?;
    let w: Vec<&str> = words.iter().map(String::as_str).collect();
    let rest = match w.as_slice() {
        ["open", "up", rest @ ..] | ["switch", "to", rest @ ..] | ["bring", "up", rest @ ..] | ["go", "to", rest @ ..] => rest,
        ["open", rest @ ..] | ["launch", rest @ ..] | ["start", rest @ ..] => rest,
        _ => return None,
    };
    let rest: Vec<&str> = rest.iter().copied().filter(|w| *w != "the").collect();
    let rest = match rest.as_slice() {
        [head @ .., "app"] | [head @ .., "application"] | [head @ .., "desktop", "app"] => head.to_vec(),
        _ => rest,
    };
    (!rest.is_empty() && rest.len() <= 3 && !rest.iter().any(|w| matches!(*w, "on" | "in" | "for" | "and" | "then" | "to")))
        .then(|| rest.join(" "))
}

/// Jarvis 1.5.32 (Joel 20 Dec 2026 11:29am: "I told it to open WhatsApp and it went to the website not the app ...
/// even though the app was in the taskbar"; 20 Dec 10:15am: "Whenever there's an app I usually would want it to
/// open the app"): a bare "open X" opens the installed desktop app X when there is one (exact name only), before
/// any website reflex. Never waits for the app list (read in the background at start-up).
pub(super) fn reflex_app(text: &str) -> Option<String> {
    let name = app_words(text)?;
    crate::commands::launcher::resolve(&name, true, false).map(|(hit, _)| hit)
}

/// Jarvis 1.2.0 reflex: the direct link for a clear one-step "go to / open / search / play" command, else None.
pub(super) fn reflex_url(text: &str) -> Option<String> {
    let words = reflex_words(text)?;
    let w: Vec<&str> = words.iter().map(String::as_str).collect();
    let (verb_len, kind) = match w.as_slice() {
        ["go", "to", ..] | ["take", "me", "to", ..] | ["pull", "up", ..] | ["show", "me", ..] | ["bring", "up", ..] => (2 + usize::from(w[0] == "take"), "go"),
        ["open", "up", ..] => (2, "go"),
        ["open", ..] | ["visit", ..] | ["load", ..] => (1, "go"),
        ["search", "for", ..] | ["look", "up", ..] => (2, "search"),
        ["search", ..] | ["find", ..] => (1, "search"),
        ["play", ..] | ["watch", ..] => (1, "play"),
        ["google", ..] if w.len() > 1 => {
            return Some(format!("https://www.google.com/search?q={}", query(&words[1..])));
        }
        _ => return None,
    };
    let rest = &words[verb_len..];
    if rest.is_empty() {
        return None;
    }
    // "search youtube for cats" / "search google for X"
    if kind == "search" && rest.len() >= 3 {
        for n in [2, 1] {
            if rest.len() > n + 1 && rest[n] == "for" {
                if let Some((_, _, Some(search))) = site(&rest[..n].join(" ")) {
                    return Some(search(&query(&rest[n + 1..])));
                }
            }
        }
    }
    // "open youtube", "go to my calendar"
    if let Some((home, _, _)) = site(&rest.join(" ")) {
        return (kind == "go").then(|| home.to_owned());
    }
    // 1.5.1 speed: a web address said aloud ("go to wikipedia.org", "open abc dot net dot au") opens directly.
    if kind == "go"
        && let Some(url) = spoken_domain(rest)
    {
        return Some(url);
    }
    let (before, _home, profile, search) = split_site(rest)?;
    let target = match before {
        [head @ .., on] if matches!(on.as_str(), "on" | "in") => head,
        [.., last] if last.ends_with("'s") || last.ends_with("’s") => before,
        _ => return None,
    };
    if target.is_empty() {
        return None;
    }
    // "mr beast's" -> "mr beast"
    let target: Vec<String> = target.iter().map(|t| t.trim_end_matches("'s").trim_end_matches("’s").to_owned()).collect();
    let target = if target.first().is_some_and(|t| t == "the") { &target[1..] } else { &target[..] };
    // Only short, plain targets are clear enough for a reflex; a described one ("the guy who posted ...") is Claude's.
    match kind {
        "go" if target.len() <= 3 => match profile {
            Some(profile) => handle(target).map(|h| profile(&h)),
            None => search.map(|s| s(&query(target))),
        },
        "search" | "play" if target.len() <= 8 => search.map(|s| s(&query(target))),
        _ => None,
    }
}

fn open_url(target: &str) -> Option<Update> {
    if target.starts_with('-') || target.contains(|c: char| c.is_whitespace() || c.is_control()) {
        return None;
    }
    let url = Url::parse(target).ok()?;
    (matches!(url.scheme(), "http" | "https") && url.has_host()).then(|| Update::SemanticAction {
        intent: "open_url".into(),
        target: target.into(),
        expected_effect: "Open URL".into(),
    })
}

fn scroll_delta(phrase: &str) -> Option<i32> {
    // The desktop backends use positive for up (X11 button 4) and negative
    // for down (X11 button 5).
    match phrase {
        "scroll up" | "向上滚" => Some(3),
        "scroll down" | "向下滚" => Some(-3),
        "page up" => Some(8),
        "page down" => Some(-8),
        _ => {
            let (direction, count) = phrase.strip_prefix("scroll ")?.split_once(' ')?;
            let sign = match direction {
                "up" => 1,
                "down" => -1,
                _ => return None,
            };
            if !count.bytes().all(|c| c.is_ascii_digit()) {
                return None;
            }
            let steps = count.bytes().fold(0, |steps, digit| {
                (steps * 10 + i32::from(digit - b'0')).min(20)
            });
            (steps > 0).then_some(sign * steps)
        }
    }
}

fn is_browser(window: Option<&WindowInfo>) -> bool {
    const NAMES: &[&str] = &[
        "firefox", "chrome", "chromium", "brave", "safari", "vivaldi", "opera",
    ];
    const TITLE_EXACT: &[&str] = &[
        "firefox",
        "mozilla firefox",
        "google chrome",
        "chromium",
        "brave",
        "safari",
        "vivaldi",
        "opera",
        "microsoft edge",
    ];
    const TITLE_BROWSERS: &[&str] = &[
        "google chrome",
        "chrome",
        "chromium",
        "mozilla firefox",
        "firefox",
        "brave",
        "microsoft edge",
        "edge",
        "vivaldi",
        "opera",
        "safari",
    ];
    let Some(window) = window else { return false };
    let boundary = |c: char| !c.is_alphanumeric();
    if let Some(app) = window
        .app
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        // Hyphenated app IDs such as google-chrome and microsoft-edge split into tokens.
        return app
            .to_ascii_lowercase()
            .split(boundary)
            .any(|token| NAMES.contains(&token) || matches!(token, "msedge" | "edge" | "arc"));
    }
    let title = window.title.trim().to_ascii_lowercase();
    TITLE_EXACT.contains(&title.as_str())
        || TITLE_BROWSERS.iter().any(|browser| {
            title.ends_with(&format!(" - {browser}"))
                || title.ends_with(&format!(" — {browser}"))
                || title.ends_with(&format!(" | {browser}"))
                || title.ends_with(&format!(" ({browser})"))
        })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_instant_open_app_is_carried_out_not_refused() {
        assert!(opens("launch_app") && opens("open_url") && !opens("clipboard_paste"));
    }

    #[test]
    fn new_tab_and_web_addresses_are_reflexes() {
        // Suite K12 (19 Dec 2026): these went to Claude for 3-4 s; open_url opens its own tab.
        for (said, url) in [
            ("Open a new tab and go to Wikipedia.org.", "https://wikipedia.org/"),
            ("open a new tab and go to wikipedia", "https://www.wikipedia.org/"),
            ("Jarvis, go to abc dot net dot au", "https://abc.net.au/"),
            ("open youtube in a new tab", "https://www.youtube.com/"),
            ("new tab and search wikipedia for chocolate cake", "https://en.wikipedia.org/w/index.php?search=chocolate+cake"),
            ("visit www.github.com", "https://www.github.com/"),
        ] {
            assert_eq!(reflex_url(said).as_deref(), Some(url), "{said}");
        }
        for said in [
            "open report.pdf",
            "go to file dot txt",
            "open a new tab and go to wikipedia and search for cake",
            "open a new tab",
            "go to the recipe",
            "open a new tab and scroll down",
        ] {
            assert_eq!(reflex_url(said), None, "{said}");
        }
    }

    #[test]
    fn reflexes_open_direct_links_without_claude() {
        for (said, url) in [
            ("Go to Mr Beast on Instagram", "https://www.instagram.com/mrbeast/"),
            ("Jarvis, go to Mr. Beast on Instagram.", "https://www.instagram.com/mrbeast/"),
            ("go to mrbeast's instagram", "https://www.instagram.com/mrbeast/"),
            ("open youtube", "https://www.youtube.com/"),
            ("Open YouTube.", "https://www.youtube.com/"),
            ("can you open gmail please", "https://mail.google.com/"),
            ("play lofi beats on youtube", "https://www.youtube.com/results?search_query=lofi+beats"),
            ("search youtube for cat videos", "https://www.youtube.com/results?search_query=cat+videos"),
            ("google best pizza sydney", "https://www.google.com/search?q=best+pizza+sydney"),
            ("go to taylor swift on tiktok", "https://www.tiktok.com/@taylorswift"),
            ("find coffee near me on google maps", "https://www.google.com/maps/search/coffee+near+me"),
            ("go to elon musk on twitter", "https://x.com/elonmusk"),
        ] {
            let got = reflex_url(said);
            if url.is_empty() {
                assert_eq!(got, None, "{said}");
            } else {
                assert_eq!(got.as_deref(), Some(url), "{said}");
                assert!(matches!(parse(said), Some(Update::SemanticAction { ref intent, ref target, .. }) if intent == "open_url" && target == url), "{said}");
            }
        }
        // planted: anything unclear, two-part or app-bound stays with Claude
        for said in [
            "message mum on whatsapp",
            "go to mr beast on instagram and like his latest post",
            "open notepad",
            "go to the settings",
            "search for my tax file",
            "go to the guy who posted that video yesterday on instagram",
            "what's on youtube",
        ] {
            assert_eq!(reflex_url(said), None, "{said}");
        }
    }

    #[test]
    fn open_app_words_pick_out_a_bare_app_name() {
        for (said, app) in [
            ("Open WhatsApp.", "whatsapp"),
            ("open the discord app", "discord"),
            ("Jarvis, switch to Spotify", "spotify"),
            ("launch microsoft teams", "microsoft teams"),
        ] {
            assert_eq!(app_words(said).as_deref(), Some(app), "{said}");
        }
        for said in ["message mum on whatsapp", "open youtube and play cats", "go to mr beast on instagram", "open"] {
            assert_eq!(app_words(said), None, "{said}");
        }
        // no installed apps off Windows: the website reflex still answers
        assert_eq!(reflex_app("open discord"), None);
    }

    #[test]
    fn drawing_phrases_clear_and_restyle_without_claude() {
        assert_eq!(parse("Clear drawings."), Some(Update::Ready(Action::Clear)));
        assert!(matches!(parse("make the text red"), Some(Update::Ready(Action::Style(_)))));
        assert!(matches!(parse("bigger text"), Some(Update::Ready(Action::Style(_)))));
        // planted: ordinary requests still go to Claude
        assert_eq!(parse("make the text file"), None);
        assert_eq!(parse("clear my downloads folder"), None);
    }

    #[test]
    fn exact_clear_and_scroll_phrases_follow_the_desktop_scroll_sign() {
        for text in [
            "clear",
            "  CLEAR\t SCREEN!  ",
            "clear annotations.",
            "clear overlay",
            "清除标注。",
            "清空标注！",
        ] {
            assert_eq!(parse(text), Some(Update::Ready(Action::Clear)), "{text}");
        }
        for (text, delta) in [
            ("scroll up", 3),
            ("向上滚", 3),
            ("scroll up 5", 5),
            ("scroll up 100000000000000000000", 20),
            ("page up", 8),
            ("scroll down", -3),
            ("向下滚", -3),
            ("scroll down 25", -20),
            ("page down", -8),
        ] {
            assert_eq!(
                parse(text),
                Some(Update::Ready(Action::Scroll {
                    target: Target::Point(NormPoint { x: 0.5, y: 0.5 }),
                    delta,
                })),
                "{text}"
            );
        }
    }

    #[test]
    fn rejects_composite_and_unrecognized_commands() {
        for text in [
            "",
            "   ",
            "clear screen AND scroll up",
            "clear THEN next tab",
            "清除标注然后向上滚",
            "清除标注接着向上滚",
            "清除标注并且向上滚",
            "clear;scroll down",
            "clear,scroll down",
            "清除标注，向上滚",
            "scroll down 0",
            "scroll up -5",
            "scroll down 3 pages",
            "click here",
            "type hello",
            "again",
            "open terminal",
        ] {
            assert_eq!(parse(text), None, "{text}");
        }
        let long = format!("open https://example.com/{}", "界".repeat(60));
        assert_eq!(parse(&long), None);
    }

    #[test]
    fn tab_switching_requires_a_browser_name_or_token() {
        let window = |app: &str, title: &str| WindowInfo {
            id: String::new(),
            title: title.into(),
            app: Some(app.into()),
            bounds: None,
        };
        let firefox = window("FireFox", "Inbox");
        let chrome = window("org.chromium.Chromium", "Draft");
        let safari = window("", "Inbox (Safari)");
        let editor = window("Editor", "Knowledge");
        let next = Some(Update::Ready(Action::Key {
            chord: vec!["Ctrl".into(), "Tab".into()],
        }));
        let previous = Some(Update::Ready(Action::Key {
            chord: vec!["Ctrl".into(), "Shift".into(), "Tab".into()],
        }));
        assert_eq!(parse_browser("next tab", Some(&firefox)), next);
        assert_eq!(parse_browser("下一个标签页", Some(&chrome)), next);
        for text in ["previous tab", "prev tab", "上一个标签页"] {
            assert_eq!(parse_browser(text, Some(&safari)), previous);
        }
        assert_eq!(parse_browser("next tab", Some(&editor)), None);
        assert_eq!(parse_browser("next tab", None), None);
        assert_eq!(parse("next tab"), None);
        for w in [
            window("Editor", "Google Chrome"),
            window("", "Edge Case Handling — VS Code"),
            window("", "Arc"),
            window("", "Microsoft Edgeware"),
            window("", "firefox-notes.md"),
        ] {
            assert_eq!(parse_browser("next tab", Some(&w)), None);
        }
        assert_eq!(
            parse_browser("NEXT TAB!", Some(&window("", "Inbox — Microsoft Edge"))),
            next
        );
    }

    #[test]
    fn opens_only_a_single_http_url_and_preserves_its_spelling() {
        for target in ["https://example.com/Mixed?q=2", "http://localhost:8080"] {
            assert_eq!(
                parse(&format!("  OpEn  {target}  ")),
                Some(Update::SemanticAction {
                    intent: "open_url".into(),
                    target: target.into(),
                    expected_effect: "Open URL".into(),
                })
            );
        }
        // 1.5.1 speed: a web address said aloud is a reflex now (K12: "go to Wikipedia.org" waited 3-4 s on Claude).
        assert!(matches!(parse("open example.com"), Some(Update::SemanticAction { ref target, .. }) if target == "https://example.com/"));
        for text in [
            "open ",
            "open https://",
            "open -https://example.com",
            "open ftp://example.com/",
            "open file:///tmp/example",
            "open https://example.com/ next please",
            "open https://exam\tple.com",
            "open https://example.com/\0abc",
        ] {
            assert_eq!(parse(text), None, "{text:?}");
        }
    }
}
