//! Instant commands, ported from the Python build (src033 app/fastpath.py).
//!
//! Common spoken commands run locally in well under a second, with no Claude call and no
//! screenshot: close / reopen / new / next tab, back, refresh, copy, paste, undo, minimise, open an
//! app by name, and so on. Anything not recognised here goes to Claude.
//!
//! Context: "reopen" right after "close 3 tabs" reopens 3 tabs; "again" repeats the last command.
//! `match_text` is a pure function, so the whole router is tested off Windows.

use std::{
    sync::LazyLock,
    time::{Duration, Instant},
};

use regex::{Captures, Regex};

pub mod exec;
pub mod guard;
pub mod launcher;

/// One thing the router wants done.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum FastAction {
    /// A key chord such as `ctrl+w`, pressed `repeat` times.
    Key { keys: String, repeat: u32 },
    Scroll { up: bool, amount: u32 },
    Type(String),
    /// `strict` means the name was not in the known-app table: if no installed app matches, the
    /// sentence goes to Claude instead of being guessed at.
    Launch { name: String, strict: bool },
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Fast {
    pub actions: Vec<FastAction>,
    pub said: String,
}

/// What the last instant commands were, so short follow-ups ("reopen", "again") make sense.
#[derive(Debug, Default)]
pub struct Context {
    last: Option<(Vec<FastAction>, String, Instant)>,
    closed_tabs: u32,
    closed_at: Option<Instant>,
    history: Vec<String>,
}

const AGAIN_WINDOW: Duration = Duration::from_secs(300);
const REOPEN_WINDOW: Duration = Duration::from_secs(1800);

impl Context {
    pub fn new() -> Self {
        Self::default()
    }

    /// Record what just ran, so "again" and "reopen" have something to refer to.
    pub fn remember(&mut self, fast: &Fast, now: Instant) {
        self.last = Some((fast.actions.clone(), fast.said.clone(), now));
        for action in &fast.actions {
            if let FastAction::Key { keys, repeat } = action
                && keys == "ctrl+w"
            {
                self.closed_tabs = *repeat;
                self.closed_at = Some(now);
            }
        }
        self.history.push(fast.said.clone());
        if self.history.len() > 8 {
            self.history.remove(0);
        }
    }

    /// Short lines for Claude: what Jarvis did locally just now.
    pub fn recent(&self) -> String {
        self.history.join("\n")
    }
}

fn re(pattern: &str) -> Regex {
    Regex::new(pattern).expect("static pattern")
}

static FILLER: LazyLock<Regex> = LazyLock::new(|| {
    re(r"^(?:(?:hey |ok |okay |please |jarvis |can you |could you |would you |just |now |and |then |so )+)")
});
static TAIL: LazyLock<Regex> =
    LazyLock::new(|| re(r"(?: (?:please|for me|now|thanks|thank you|jarvis))+$"));
static OPEN_SELF: LazyLock<Regex> = LazyLock::new(|| {
    re(r"^(?:hey |ok |okay |please )*(?:open|launch|start|reopen|re open|search for|find) (?:up )?(?:jarvis|jervis|travis|charvis)$")
});
static SELF_NAMES: LazyLock<Regex> =
    LazyLock::new(|| re(r"^(jarvis|jervis|travis|charvis|yourself|you)$"));
static CLAUDE_NAME: LazyLock<Regex> = LazyLock::new(|| {
    re(concat!(
        r"^(?:claude|claud|cloud|clawed|clode|clod|cloudy|claudia)(?: ?(?:duet|duets|due|do it|duo|",
        r"jouet|joelle|joel|dueto|dual|jewett|jouette|to it|desktop|app))?$"
    ))
});
static CLOSE_TABS: LazyLock<Regex> = LazyLock::new(|| {
    re(r"^close (?:(?:the )?(\w+) )?(?:(?:last|recent|other|open) )?tabs?(?: (?:i (?:just )?opened|you opened))?$")
});
static KEEP_THIS_TAB: LazyLock<Regex> = LazyLock::new(|| {
    re(r"\b(?:other|others|rest|except|but (?:this|that|the|my|one|it)|apart from|besides|everything but|all but|not|only|instead|without|leave|keep)\b")
});
static CORRECTION: LazyLock<Regex> = LazyLock::new(|| {
    re(r"^(?:no\b|nope\b|not that|wrong|i said\b|i meant\b|i mean\b|that's not|thats not|that is not|i didn't|i did not|i asked)")
});
static CLOSE_IT: LazyLock<Regex> =
    LazyLock::new(|| re(r"^close (?:it|this|that|this one|that one)$"));
static REOPEN: LazyLock<Regex> = LazyLock::new(|| {
    re(concat!(
        r"^(?:re ?open|bring (?:them |those |the tabs |that |it )?back|undo close|restore|open back up|open again)",
        r"(?: (?:the |that |those |my |them|it|these )?(\w+)?)?(?: ?(?:tab|tabs|ones|back))*",
        r"(?: (?:i|you) (?:just )?closed)?$"
    ))
});
static OPEN_APP: LazyLock<Regex> = LazyLock::new(|| {
    re(r"^(?:open|launch|start|run|bring up|pull up|go to|switch to) (?:up )?(?:the |my )?(.+?)(?: app| application| program)?$")
});
// Jarvis 1.5.16 (Joel 19 Dec 2026 10:40pm yes to the local fast path): "scroll down to the recipe (on both tabs)"
// is find-on-page done locally (Ctrl+F, the words, Enter, Esc), with no Claude round trip (K1 spent 2.2 s in Claude).
static FIND_ON_PAGE: LazyLock<Regex> = LazyLock::new(|| {
    re(concat!(
        r"^(?:scroll|jump|skip|move)(?: (?:back )?(?:down|up))? to (?:the |a |where it says |where )?(?P<what>.+?)",
        r"(?: (?:section|part|bit|heading))?(?: on (?P<both>both|the two|two|2|both of the|both the) (?:tabs|pages)(?: and (?:tabs|pages))?)?$"
    ))
});
// Words that make a "scroll to ..." target a place, not text to find, or too vague to search for.
static NOT_FINDABLE: LazyLock<Regex> = LazyLock::new(|| {
    re(r"\b(top|bottom|start|end|beginning|middle|it|that|this|there|here|and|then|tab|tabs|page|pages)\b")
});
pub const FIND_SAID: &str = "scrolled to ";

static TYPE: LazyLock<Regex> = LazyLock::new(|| re(r"^(?:type|write) (?:out )?(.+)$"));
static AGAIN: LazyLock<Regex> = LazyLock::new(|| {
    re(r"^(?:again|do (?:it|that) again|one more(?: time)?|once more|repeat(?: that)?)$")
});
// Words that make "open X" a job for Claude, not a launch (a file, a site, a search, an email ...).
static NOT_AN_APP: LazyLock<Regex> = LazyLock::new(|| {
    re(concat!(
        r"\b(file|folder|document|email|emails|message|website|site|page|link|tab|tabs|search|",
        r"and|then|with|in|on|from|to|my last|latest|recent|it|that|this|them|those)\b"
    ))
});

/// Lowercase, strip punctuation, collapse spaces.
pub fn basic(text: &str) -> String {
    static JUNK: LazyLock<Regex> = LazyLock::new(|| re(r"[^a-z0-9' ]+"));
    let t = text.to_lowercase().replace('\u{2019}', "'").replace('-', " ");
    let t = JUNK.replace_all(&t, " ");
    t.split_whitespace().collect::<Vec<_>>().join(" ")
}

/// `basic` plus leading filler ("hey jarvis, please") and trailing politeness.
pub fn norm(text: &str) -> String {
    let t = basic(text);
    let t = FILLER.replace(&t, "");
    let t = TAIL.replace(&t, "");
    t.trim().to_string()
}

fn number_word(word: &str) -> Option<u32> {
    Some(match word {
        "a" | "an" | "one" | "the" | "that" | "this" | "it" | "last" => 1,
        "two" | "to" | "too" | "both" => 2,
        "three" => 3,
        "four" | "for" => 4,
        "five" => 5,
        "six" => 6,
        "seven" => 7,
        "eight" => 8,
        "nine" => 9,
        "ten" => 10,
        // 0 means "as many as were closed" / "everything": the caller decides.
        "all" | "those" | "these" => 0,
        _ => return None,
    })
}

fn count(word: Option<&str>, default: u32) -> u32 {
    match word {
        None => default,
        Some(w) if !w.is_empty() && w.bytes().all(|b| b.is_ascii_digit()) => {
            w.parse::<u32>().unwrap_or(20).clamp(1, 20)
        }
        Some(w) => number_word(w).unwrap_or(default),
    }
}

fn key(keys: &str, repeat: u32) -> FastAction {
    FastAction::Key {
        keys: keys.into(),
        repeat: repeat.clamp(1, 20),
    }
}

fn one(keys: &str, said: &str) -> (Vec<FastAction>, String) {
    (vec![key(keys, 1)], said.into())
}

type Simple = fn(&Captures) -> (Vec<FastAction>, String);

static SIMPLE: LazyLock<Vec<(Regex, Simple)>> = LazyLock::new(|| {
    let table: Vec<(&str, Simple)> = vec![
        (r"(?:open (?:a )?)?new tab", |_| one("ctrl+t", "opened a new tab")),
        (r"(?:go to |switch to )?(?:the )?next tab", |_| one("ctrl+Tab", "next tab")),
        (r"(?:go to |switch to )?(?:the )?(?:previous|last|prior) tab", |_| {
            one("ctrl+shift+Tab", "previous tab")
        }),
        (r"(?:new|open a new) window", |_| one("ctrl+n", "opened a new window")),
        (r"(?:go )?back", |_| one("alt+Left", "went back")),
        (r"(?:go )?forward", |_| one("alt+Right", "went forward")),
        (r"(?:refresh|reload)(?: (?:the |this )?page)?", |_| one("F5", "refreshed")),
        (r"copy(?: (?:that|this|it))?", |_| one("ctrl+c", "copied")),
        (r"paste(?: (?:that|this|it))?", |_| one("ctrl+v", "pasted")),
        (r"cut(?: (?:that|this|it))?", |_| one("ctrl+x", "cut")),
        (r"undo(?: (?:that|this|it))?", |_| one("ctrl+z", "undone")),
        (r"redo(?: (?:that|this|it))?", |_| one("ctrl+y", "redone")),
        (r"select all", |_| one("ctrl+a", "selected all")),
        (r"save(?: (?:that|this|it|the file))?", |_| one("ctrl+s", "saved")),
        (r"(?:minimi[sz]e|hide)(?: (?:this|the|that))?(?: window)?", |_| {
            (vec![key("super+Down", 2)], "minimised".into())
        }),
        (
            r"(?:maximi[sz]e|full screen|make (?:it|this) (?:big|bigger|full screen))(?: (?:this|the|that))?(?: window)?",
            |_| one("super+Up", "maximised"),
        ),
        (r"(?:show (?:the )?desktop|minimi[sz]e everything)", |_| {
            one("super+d", "showed the desktop")
        }),
        (r"(?:switch (?:window|windows|app|apps)|alt tab)", |_| {
            one("alt+Tab", "switched window")
        }),
        (r"scroll (up|down)(?: (?:a bit|a lot|more))?", |m| {
            let up = &m[1] == "up";
            let amount = if m[0].contains("a lot") { 10 } else { 5 };
            (
                vec![FastAction::Scroll { up, amount }],
                format!("scrolled {}", &m[1]),
            )
        }),
        (r"(?:go to |scroll to )?(?:the )?(top|bottom)(?: of (?:the )?page)?", |m| {
            let keys = if &m[1] == "top" { "ctrl+Home" } else { "ctrl+End" };
            (vec![key(keys, 1)], format!("went to the {}", &m[1]))
        }),
        (r"(?:zoom in|make (?:it|the text) bigger)", |_| one("ctrl+plus", "zoomed in")),
        (r"(?:zoom out|make (?:it|the text) smaller)", |_| one("ctrl+minus", "zoomed out")),
        (r"close (?:this |the )?window", |_| one("alt+F4", "closed the window")),
        (r"(?:mute|unmute)(?: (?:the )?(?:sound|volume|audio))?", |_| {
            one("VolumeMute", "toggled mute")
        }),
        (r"(?:volume up|turn (?:it|the volume) up|louder)", |_| {
            (vec![key("VolumeUp", 5)], "volume up".into())
        }),
        (r"(?:volume down|turn (?:it|the volume) down|quieter)", |_| {
            (vec![key("VolumeDown", 5)], "volume down".into())
        }),
    ];
    table
        .into_iter()
        .map(|(pattern, f)| (re(&format!("^{pattern}$")), f))
        .collect()
});

/// Names Whisper tends to mangle, mapped to what to launch.
fn app_fix(name: &str) -> Option<&'static str> {
    Some(match name {
        "claude duet" | "claude jouet" | "claude joelle" | "claude do it" | "claude due" | "cloud"
        | "clawed" | "claud" | "claude" => "Claude",
        "chrome" | "google chrome" => "Google Chrome",
        "the browser" | "browser" | "edge" => "Microsoft Edge",
        "outlook" => "Outlook",
        "excel" => "Excel",
        "word" => "Word",
        "notepad" | "note pad" => "Notepad",
        "calculator" => "Calculator",
        "file explorer" | "explorer" | "files" => "File Explorer",
        "settings" => "Settings",
        "spotify" => "Spotify",
        "teams" => "Microsoft Teams",
        "whatsapp" | "whats app" => "WhatsApp",
        "discord" => "Discord",
        "slack" => "Slack",
        "zoom" => "Zoom",
        "terminal" => "Terminal",
        "powershell" => "PowerShell",
        "vs code" | "visual studio code" => "Visual Studio Code",
        "task manager" => "Task Manager",
        _ => return None,
    })
}

fn said_tabs(verb: &str, n: u32) -> String {
    format!("{verb} {n} tab{}", if n > 1 { "s" } else { "" })
}

/// An instant command for `text`, or `None` (give it to Claude).
pub fn match_text(text: &str, ctx: &Context, now: Instant) -> Option<Fast> {
    let fast = |actions: Vec<FastAction>, said: String| Some(Fast { actions, said });
    if OPEN_SELF.is_match(&basic(text)) {
        return fast(vec![], "I'm already open".into());
    }
    let t = norm(text);
    if t.is_empty() || t.split(' ').count() > 9 {
        return None;
    }
    if AGAIN.is_match(&t) {
        return match &ctx.last {
            Some((actions, said, at)) if now.saturating_duration_since(*at) < AGAIN_WINDOW => {
                fast(actions.clone(), format!("{said} again"))
            }
            _ => None,
        };
    }
    // "close the other tabs" / "close the rest" / "close all but this one" / "close the YouTube tab":
    // the tab on screen is the one to KEEP (or another named tab), so Ctrl+W here would close the wrong
    // one. Claude looks at the tab strip first (Joel's laptop log 21 Dec 7:02pm: "close the other tabs"
    // closed the weather tab he was looking at).
    // General (FOUNDER-RULE Joel 21 Dec 2026: "it doesn't just have to know how to close other tabs"): a shortcut
    // never acts on part of a sentence. Words that narrow or flip what to act on, and corrections of the last
    // request, always go to Claude, for every shortcut, not just tabs.
    if KEEP_THIS_TAB.is_match(&t) || CORRECTION.is_match(&basic(text)) {
        return None;
    }
    if let Some(m) = CLOSE_TABS.captures(&t) {
        let w = m.get(1).map(|g| g.as_str());
        if let Some(w) = w
            && number_word(w).is_none()
            && !w.bytes().all(|b| b.is_ascii_digit())
        {
            return None; // a named tab ("close the youtube tab"), not a count
        }
        let n = count(w, 1);
        if n == 0 {
            return None; // "close all tabs" / "close those tabs": let Claude look first
        }
        return fast(vec![key("ctrl+w", n)], said_tabs("closed", n));
    }
    if CLOSE_IT.is_match(&t)
        || matches!(
            t.as_str(),
            "close tab" | "close the tab" | "close this tab" | "close that tab"
        )
    {
        return fast(vec![key("ctrl+w", 1)], "closed the tab".into());
    }
    if let Some(m) = REOPEN.captures(&t) {
        let w = m.get(1).map(|g| g.as_str());
        let explicit = w.is_some_and(|w| number_word(w).is_some() || w.bytes().all(|b| b.is_ascii_digit()));
        let mut n = if explicit { count(w, 1) } else { 0 };
        if n == 0 {
            // "reopen" / "reopen those tabs" / "reopen them": as many as were closed
            n = match ctx.closed_at {
                Some(at) if ctx.closed_tabs > 0 && now.saturating_duration_since(at) < REOPEN_WINDOW => {
                    ctx.closed_tabs
                }
                _ => 1,
            };
        }
        if let Some(w) = w
            && number_word(w).is_none()
            && !w.bytes().all(|b| b.is_ascii_digit())
            && !matches!(w, "tab" | "tabs" | "ones" | "back" | "them" | "it")
        {
            return None; // "reopen outlook" etc.: Claude
        }
        return fast(vec![key("ctrl+shift+t", n)], said_tabs("reopened", n));
    }
    if let Some(m) = FIND_ON_PAGE.captures(&t) {
        let what = m["what"].trim();
        if !what.is_empty() && what.split(' ').count() <= 4 && !NOT_FINDABLE.is_match(what) {
            let find = [key("ctrl+f", 1), FastAction::Type(what.to_string()), key("enter", 1), key("escape", 1)];
            let mut actions = find.to_vec();
            let both = m.name("both").is_some();
            if both {
                actions.push(key("ctrl+shift+tab", 1));
                actions.extend(find);
            }
            return fast(actions, format!("{FIND_SAID}{what}{}", if both { " on both tabs" } else { "" }));
        }
    }
    for (rx, f) in SIMPLE.iter() {
        if let Some(m) = rx.captures(&t) {
            let (actions, said) = f(&m);
            return fast(actions, said);
        }
    }
    if let Some(m) = TYPE.captures(&t)
        && m[1].len() < 200
    {
        let trimmed = text.trim();
        let typed = trimmed.split_once(' ').map_or(m[1].to_string(), |(_, rest)| rest.to_string());
        return fast(vec![FastAction::Type(typed)], "typed it".into());
    }
    if let Some(m) = OPEN_APP.captures(&t) {
        let name = m[1].trim();
        if SELF_NAMES.is_match(name) {
            return fast(vec![], "I'm already open".into());
        }
        if CLAUDE_NAME.is_match(name) {
            return fast(
                vec![FastAction::Launch { name: "Claude".into(), strict: false }],
                "opened Claude".into(),
            );
        }
        if let Some(app) = app_fix(name) {
            return fast(
                vec![FastAction::Launch { name: app.into(), strict: false }],
                format!("opened {app}"),
            );
        }
        if NOT_AN_APP.is_match(name) || name.split(' ').count() > 3 || name.contains('.') {
            return None;
        }
        return fast(
            vec![FastAction::Launch { name: name.into(), strict: true }],
            format!("opened {name}"),
        );
    }
    None
}

#[cfg(test)]
mod tests;
