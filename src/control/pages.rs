//! Which web pages Jarvis has opened and what the person asked for, so a page is opened once and nothing is closed
//! unasked.
//! FIX-CLASS page-reopened-or-closed-unasked (Joel 22 Dec 2026: "it opened the weather tab and then it closed it and
//! opened a new window of Chrome and then looked it up again"): (1) a page Jarvis opened that is still on screen is
//! read, not opened again, and a narrower search reuses its tab; (2) closing a window or tab needs the person's words.
//! OWNER: control/pages.rs TEST: cargo test --lib pages_
use std::{
    sync::Mutex,
    time::{Duration, Instant},
};

use url::Url;

const KEEP: Duration = Duration::from_secs(15 * 60);
const MAX: usize = 24;

struct Page {
    url: String,
    /// Browser window title once the page had come up; None if the title never changed.
    title: Option<String>,
    request: u64,
    at: Instant,
}

#[derive(Default)]
struct State {
    /// The request being carried out, lowercase, and the one before it.
    words: String,
    previous: String,
    request: u64,
    pages: Vec<Page>,
}

static STATE: Mutex<Option<State>> = Mutex::new(None);

fn with<T>(f: impl FnOnce(&mut State) -> T) -> T {
    f(STATE.lock().unwrap_or_else(|e| e.into_inner()).get_or_insert_with(State::default))
}

/// The person's words, before they go to Claude.
pub fn asked(text: &str) {
    with(|s| s.asked(text));
}

pub(super) fn plan(url: &str, front: Option<&str>) -> Plan {
    with(|s| s.plan(url, front, Instant::now()))
}

pub(super) fn opened(url: &str, before: Option<&str>, after: Option<&str>) {
    with(|s| s.opened(url, before, after, Instant::now()));
}

pub(super) fn close_wanted() -> bool {
    with(|s| s.close_wanted())
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) enum Plan {
    Open,
    /// This very page is in front already.
    InFront,
    /// This page was opened before under this window title: try to bring it back first.
    BringBack(String),
    /// A narrower version of the search in front: load it in the same tab.
    SameTab,
}

pub(super) const LEAVE_OPEN: &str = "Not done: that would close a window or tab the person did not ask to close. Leave it open. To use something else, bring it to the front with focus_window or open_url, then carry on with the same task.";

/// Key chords that close a tab or window.
pub(super) fn closes(chord: &[String]) -> bool {
    let mut keys: Vec<String> = chord.iter().map(|k| k.to_ascii_lowercase()).collect();
    for k in &mut keys {
        if k == "control" {
            *k = "ctrl".into();
        }
    }
    let has = |k: &str| keys.iter().any(|x| x == k);
    (has("ctrl") && (has("w") || has("f4"))) || (has("alt") && has("f4"))
}

fn words(text: &str) -> Vec<String> {
    text.to_lowercase().split(|c: char| !c.is_alphanumeric()).filter(|w| !w.is_empty()).map(str::to_owned).collect()
}

fn any(text: &str, list: &[&str]) -> bool {
    let line = format!(" {} ", words(text).join(" "));
    list.iter().any(|w| line.contains(&format!(" {w} ")))
}

/// (site and path, words searched for) of a search page.
fn search(url: &str) -> Option<(String, Vec<String>)> {
    let u = Url::parse(url).ok()?;
    let q = u.query_pairs().find(|(k, _)| matches!(&**k, "q" | "search_query" | "k"))?.1.into_owned();
    let mut w = words(&q);
    w.sort();
    w.dedup();
    (!w.is_empty()).then(|| (format!("{}{}", u.host_str().unwrap_or("").trim_start_matches("www."), u.path()), w))
}

fn same(a: &str, b: &str) -> bool {
    let key = |u: &str| match search(u) {
        Some((site, w)) => format!("{site}?{}", w.join(" ")),
        None => u.split("://").last().unwrap_or(u).trim_start_matches("www.").trim_end_matches('/').to_owned(),
    };
    key(a) == key(b)
}

fn narrower(a: &str, b: &str) -> bool {
    let (Some((s1, a)), Some((s2, b))) = (search(a), search(b)) else { return false };
    // "chocolate cake recipe" and "chocolate cookie recipe" are two pages; "Bondi weather tomorrow 7am" and
    // "Bondi weather tomorrow hourly rain" are one.
    let one = |a: &[String], b: &[String]| {
        let shared = a.iter().filter(|w| b.contains(w)).count();
        shared >= 2 && shared * 4 >= a.len().min(b.len()) * 3
    };
    // Shared date words prove nothing ("Bondi Beach restaurants tomorrow" is not the weather page), so the topics alone decide.
    s1 == s2 && one(&topic(&a), &topic(&b))
}

/// What a search is about, without when it is for or how it is asked: "Bondi Beach weather tomorrow 7am hourly" and "Bondi Beach hourly forecast
/// Wednesday 23 December evening when does the rain stop" are both Bondi Beach weather (1.6.48, Windows K30, 22 Dec 2026: the second one opened a
/// second tab). OWNER: control/pages.rs TEST: cargo test --lib pages_
fn topic(words: &[String]) -> Vec<String> {
    const WHEN: &[&str] = &[
        "today", "tonight", "tomorrow", "now", "monday", "tuesday", "wednesday", "thursday", "friday", "saturday", "sunday", "january", "february",
        "march", "april", "may", "june", "july", "august", "september", "october", "november", "december", "morning", "afternoon", "evening",
        "night", "midday", "am", "pm", "hour", "hours", "hourly", "daily", "week", "weekend", "next", "this", "by",
    ];
    const ASKED: &[&str] = &["a", "an", "the", "is", "are", "will", "does", "do", "what", "when", "how", "where", "of", "for", "in", "at", "on", "it", "like", "to"];
    const WEATHER: &[&str] = &["forecast", "rain", "raining", "rainy", "temperature", "temperatures", "sunny", "wind", "showers"];
    let mut t: Vec<String> = words
        .iter()
        .filter(|w| !WHEN.contains(&w.as_str()) && !ASKED.contains(&w.as_str()) && !w.starts_with(|c: char| c.is_ascii_digit()))
        .map(|w| if WEATHER.contains(&w.as_str()) { "weather".to_owned() } else { w.clone() })
        .collect();
    t.sort();
    t.dedup();
    t
}

/// The page part of the window title carries the site's name ("YouTube - Google Chrome" for youtube.com). The
/// browser's own name after the last " - " never counts ("Google Chrome" is not google.com).
fn front_names(title: Option<&str>, url: &str) -> bool {
    let Some(title) = title else { return false };
    let Ok(u) = Url::parse(url) else { return false };
    let host = u.host_str().unwrap_or("").trim_start_matches("www.");
    let site = host.split('.').next().unwrap_or("");
    let shown = title.rsplit_once(" - ").map_or(title, |(page, _)| page);
    !site.is_empty() && words(shown).iter().any(|w| w == site)
}

impl Page {
    fn shown_in(&self, title: &str) -> bool {
        if self.title.as_deref() == Some(title) {
            return true;
        }
        let shown = words(title);
        search(&self.url).is_some_and(|(_, w)| w.len() >= 2 && w.iter().all(|x| shown.contains(x)))
    }
}

impl State {
    fn asked(&mut self, text: &str) {
        // The rest of a sentence already being carried out is the same request.
        if text.starts_with("[The person kept talking") {
            self.words = format!("{} {}", self.words, text.to_lowercase());
            return;
        }
        // The final reading of a sentence Jarvis started on early ("go to youtube", then "go to YouTube for me").
        let (old, new) = (words(&self.words), words(text));
        if !old.is_empty() && new.starts_with(&old) {
            self.words = text.to_lowercase();
            return;
        }
        self.previous = std::mem::replace(&mut self.words, text.to_lowercase());
        self.request += 1;
    }

    fn plan(&self, url: &str, front: Option<&str>, now: Instant) -> Plan {
        if any(&self.words, &["new tab", "new window", "another", "again", "refresh", "reload", "twice", "tabs"]) {
            return Plan::Open;
        }
        let explicit = any(&self.words, &["open", "go to", "pull up", "take me", "bring up", "visit"]);
        let known = self
            .pages
            .iter()
            .rev()
            .filter(|p| now.duration_since(p.at) < KEEP && (p.request == self.request || !explicit));
        for page in known {
            let front_title = front;
            let front = front.is_some_and(|t| page.shown_in(t));
            if same(&page.url, url) {
                if front {
                    return Plan::InFront;
                }
                if let Some(title) = &page.title {
                    return Plan::BringBack(title.clone());
                }
                // Opened by the instant reflex for this very request, before any title was read.
                if page.request == self.request && search(url).is_none() && front_names(front_title, url) {
                    return Plan::InFront;
                }
            } else if front && (narrower(&page.url, url) || (page.request == self.request && self.rewording(&page.url, url))) {
                return Plan::SameTab;
            }
        }
        Plan::Open
    }

    /// 1.6.46 (K30: "Bondi weather tomorrow 7am hourly", then "Bondi Beach NSW hour by hour forecast tomorrow" in a second tab): a new
    /// search for the same request that adds nothing the person said is the same question put another way. "A cake recipe and a
    /// cookie recipe" is two: "cookie" is in the person's words and not in the first search.
    fn rewording(&self, old: &str, new: &str) -> bool {
        let (Some((s1, a)), Some((s2, b))) = (search(old), search(new)) else { return false };
        let said = words(&self.words);
        s1 == s2 && a.iter().any(|w| b.contains(w)) && !b.iter().any(|w| !a.contains(w) && said.contains(w))
    }

    fn opened(&mut self, url: &str, before: Option<&str>, after: Option<&str>, now: Instant) {
        // A title that did not change, or a blank tab, says nothing about this page.
        let title = after
            .filter(|t| !t.trim().is_empty() && Some(*t) != before && !any(t, &["new tab", "untitled", "about blank"]))
            .map(str::to_owned);
        self.pages.retain(|p| !same(&p.url, url) && now.duration_since(p.at) < KEEP);
        if self.pages.len() >= MAX {
            self.pages.remove(0);
        }
        self.pages.push(Page { url: url.to_owned(), title, request: self.request, at: now });
    }

    fn close_wanted(&self) -> bool {
        const CLOSE: &[&str] = &[
            "close", "closed", "closing", "quit", "exit", "shut", "kill", "end", "get rid", "clear", "clean", "tidy", "dismiss",
            "remove", "undo", "wrong", "instead", "x out", "the x", "the cross", "only keep", "just keep",
        ];
        // No request known (a remembered routine, a tool call): nothing to judge by.
        self.words.trim().is_empty()
            || any(&self.words, CLOSE)
            // "yes", "the other one": a short answer carries on the request before it.
            || (words(&self.words).len() <= 4 && any(&self.previous, CLOSE))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const FIRST: &str = "https://www.google.com/search?q=Bondi+weather+tomorrow+7am";
    const HOURLY: &str = "https://www.google.com/search?q=Bondi+weather+tomorrow+hourly+rain";
    const TITLE: &str = "Bondi weather tomorrow 7am - Google Search - Google Chrome";

    fn after_weather() -> (State, Instant) {
        let (mut s, now) = (State::default(), Instant::now());
        s.asked("And go to the weather for tomorrow at 7am at Bondi.");
        assert_eq!(s.plan(FIRST, Some("New Tab - Google Chrome"), now), Plan::Open);
        s.opened(FIRST, Some("New Tab - Google Chrome"), Some(TITLE), now);
        (s, now)
    }

    #[test]
    fn pages_a_follow_up_asked_with_other_date_words_is_the_same_page() {
        let g = |q: &str| format!("https://www.google.com/search?q={}", q.replace(' ', "+"));
        // Round 51061040274 K30, the exact searches.
        assert!(narrower(&g("Bondi Beach weather tomorrow 7am hourly"), &g("Bondi Beach hourly forecast Wednesday 23 December evening when does the rain stop")));
        for (a, b) in [
            ("chocolate cake recipe", "chocolate cookie recipe"),
            ("Bondi weather tomorrow", "Manly weather tomorrow"),
            ("Bondi Beach weather tomorrow", "Bondi Beach restaurants tomorrow evening"),
            ("Sydney weather today", "Sydney train times today"),
        ] {
            assert!(!narrower(&g(a), &g(b)), "{a} / {b}");
        }
    }

    #[test]
    fn pages_search_put_another_way_stays_in_the_tab() {
        let now = Instant::now();
        let g = |q: &str| format!("https://www.google.com/search?q={q}");
        let mut s = State::default();
        s.asked("Go to the weather for tomorrow at 7am at Bondi.");
        let first = g("Bondi+weather+tomorrow+7am+hourly");
        s.opened(&first, Some("New Tab - Google Chrome"), Some("Bondi weather tomorrow 7am hourly - Google Search - Google Chrome"), now);
        let front = Some("Bondi weather tomorrow 7am hourly - Google Search - Google Chrome");
        assert_eq!(s.plan(&g("Bondi+Beach+NSW+hour+by+hour+forecast+tomorrow"), front, now), Plan::SameTab);
        // Two things asked for in one request are two pages.
        let mut s = State::default();
        s.asked("Find me a chocolate cake recipe and a cookie recipe.");
        s.opened(&g("chocolate+cake+recipe"), Some("New Tab - Google Chrome"), Some("chocolate cake recipe - Google Search - Google Chrome"), now);
        assert_eq!(s.plan(&g("cookie+recipe"), Some("chocolate cake recipe - Google Search - Google Chrome"), now), Plan::Open);
    }

    #[test]
    fn pages_a_later_question_reuses_the_page_on_screen() {
        let (mut s, now) = after_weather();
        s.asked("Okay, and what time of day does the rain go away?");
        s.asked("[The person kept talking: their whole sentence was \"x\".] y");
        assert_eq!(s.plan(FIRST, Some(TITLE), now), Plan::InFront);
        assert_eq!(s.plan(HOURLY, Some(TITLE), now), Plan::SameTab);
        assert_eq!(s.plan(FIRST, Some("Discord"), now), Plan::BringBack(TITLE.into()));
        assert_eq!(s.plan(HOURLY, Some("Discord"), now), Plan::Open);
    }

    #[test]
    fn pages_other_pages_and_plain_open_requests_still_open() {
        let (mut s, now) = after_weather();
        for ask in ["Go to the weather at Bondi", "Look it up again", "Search it in a new tab"] {
            s.asked(ask);
            assert_eq!(s.plan(FIRST, Some(TITLE), now), Plan::Open, "{ask}");
        }
        s.asked("find me a cookie recipe");
        assert_eq!(s.plan("https://youtube.com/", Some(TITLE), now), Plan::Open);
        assert_eq!(s.plan("https://www.google.com/search?q=Sydney+weather", Some(TITLE), now), Plan::Open);
        let (cake, cookie) = ("https://www.google.com/search?q=chocolate+cake+recipe", "https://www.google.com/search?q=chocolate+cookie+recipe");
        s.opened(cake, None, Some("chocolate cake recipe - Google Search"), now);
        assert_eq!(s.plan(cookie, Some("chocolate cake recipe - Google Search"), now), Plan::Open);
        // Planted: the title never changed, so the page before it is not mistaken for this one.
        s.opened("https://youtube.com", Some("Inbox - Gmail"), Some("Inbox - Gmail"), now);
        assert_eq!(s.plan("https://youtube.com", Some("Inbox - Gmail"), now), Plan::Open);
        // Old pages are forgotten.
        assert_eq!(s.plan(cake, Some("chocolate cake recipe - Google Search"), now + KEEP), Plan::Open);
    }

    #[test]
    fn pages_the_final_reading_of_an_early_open_opens_nothing_more() {
        let now = Instant::now();
        let mut s = State::default();
        s.asked("go to youtube");
        s.opened("https://youtube.com", Some("Inbox - Gmail"), None, now);
        s.asked("Go to YouTube for me.");
        assert_eq!(s.plan("https://www.youtube.com/", Some("YouTube - Google Chrome"), now), Plan::InFront);
        assert_eq!(s.plan("https://www.youtube.com/", Some("Inbox - Gmail"), now), Plan::Open);
        assert!(!front_names(Some("Inbox - Google Chrome"), "https://google.com"));
        s.asked("open youtube");
        assert_eq!(s.plan("https://youtube.com", Some("YouTube - Google Chrome"), now), Plan::Open, "a new request opens");
    }

    #[test]
    fn pages_closing_needs_the_persons_words() {
        let mut s = State::default();
        assert!(s.close_wanted(), "nothing known: never blocks");
        for (ask, want) in [
            ("What's the weather at Bondi at 7am tomorrow?", false),
            ("Okay, and what time of day does the rain go away?", false),
            ("Can you close the other tabs?", true),
            ("Yes please", true),
            ("Search for a chocolate cake recipe", false),
            ("Get rid of that window", true),
            ("Click the X in the top right corner", true),
        ] {
            s.asked(ask);
            assert_eq!(s.close_wanted(), want, "{ask}");
        }
        let k = |c: &[&str]| closes(&c.iter().map(|x| x.to_string()).collect::<Vec<_>>());
        assert!(k(&["Ctrl", "W"]) && k(&["Alt", "F4"]) && k(&["Control", "Shift", "w"]) && k(&["Ctrl", "F4"]));
        assert!(!k(&["Ctrl", "L"]) && !k(&["W"]) && !k(&["Alt", "Tab"]) && !k(&["F4"]));
    }
}
