//! The same phrases as the Python tests (src033 tests/test_fastpath.py, test_voice_commands.py).
use super::*;

fn k(text: &str, ctx: &Context) -> Option<Vec<(String, u32)>> {
    match_text(text, ctx, Instant::now()).map(|f| {
        f.actions
            .iter()
            .map(|a| match a {
                FastAction::Key { keys, repeat } => (format!("key:{keys}"), *repeat),
                FastAction::Launch { name, .. } => (format!("launch:{name}"), 1),
                FastAction::Type(t) => (format!("type:{t}"), 1),
                FastAction::Scroll { up, .. } => (format!("scroll:{}", if *up { "up" } else { "down" }), 1),
            })
            .collect()
    })
}

fn one_key(keys: &str, repeat: u32) -> Option<Vec<(String, u32)>> {
    Some(vec![(format!("key:{keys}"), repeat)])
}

fn say(text: &str, ctx: &mut Context) -> Option<Vec<(String, u32)>> {
    let now = Instant::now();
    let fast = match_text(text, ctx, now)?;
    ctx.remember(&fast, now);
    k(text, ctx).filter(|_| true)
}

#[test]
fn close_tabs() {
    let c = Context::new();
    assert_eq!(k("Close this tab.", &c), one_key("ctrl+w", 1));
    assert_eq!(k("Jarvis, close three tabs please", &c), one_key("ctrl+w", 3));
    assert_eq!(k("close 2 tabs", &c), one_key("ctrl+w", 2));
    assert_eq!(k("close all tabs", &c), None, "close all tabs goes to Claude");
}

#[test]
fn close_other_tabs_never_closes_the_one_on_screen() {
    // Joel's laptop log, 21 Dec 2026 7:02pm: "Can you close the other tabs?" pressed Ctrl+W on the weather tab.
    let c = Context::new();
    for t in [
        "Can you close the other tabs?",
        "I said to close the other tabs.",
        "close other tabs",
        "close the rest of the tabs",
        "close all tabs except this one",
        "close every tab but this one",
        "close the 2 other tabs",
        "close all the other tabs",
        "close the youtube tab",
        "close the weather tab",
        "I said the other tabs, not the one you were on.",
        "no, close the tab",
        "scroll down but not too much",
        "copy only the first line",
        "minimise everything except Chrome",
        "close the window but keep Chrome",
        "I meant go back",
    ] {
        assert_eq!(k(t, &c), None, "{t} must go to Claude, not Ctrl+W");
    }
    // plain counts still instant
    assert_eq!(k("close the tab", &c), one_key("ctrl+w", 1));
    assert_eq!(k("close the last tab", &c), one_key("ctrl+w", 1));
    assert_eq!(k("close two tabs", &c), one_key("ctrl+w", 2));
}

#[test]
fn reopen_uses_context() {
    let mut c = Context::new();
    let now = Instant::now();
    let f = match_text("close three tabs", &c, now).unwrap();
    c.remember(&f, now);
    assert_eq!(k("Reopen.", &c), one_key("ctrl+shift+t", 3));
    assert_eq!(k("reopen those tabs", &c), one_key("ctrl+shift+t", 3));
    assert_eq!(k("bring them back", &c), one_key("ctrl+shift+t", 3));
    assert_eq!(k("reopen one tab", &c), one_key("ctrl+shift+t", 1));
    assert_eq!(k("reopen", &Context::new()), one_key("ctrl+shift+t", 1), "no context = 1");
    assert_eq!(k("reopen outlook", &c), None);
    let said = match_text("reopen", &c, now).unwrap().said;
    assert_eq!(said, "reopened 3 tabs");
}

#[test]
fn reopen_context_expires() {
    let mut c = Context::new();
    let now = Instant::now();
    let f = match_text("close three tabs", &c, now).unwrap();
    c.remember(&f, now);
    let later = now + Duration::from_secs(1900);
    let f = match_text("reopen", &c, later).unwrap();
    assert_eq!(f.actions, vec![key("ctrl+shift+t", 1)]);
}

#[test]
fn open_claude_duet_and_mishearings() {
    let c = Context::new();
    let claude = Some(vec![("launch:Claude".to_string(), 1)]);
    assert_eq!(k("Open Claude Duet.", &c), claude);
    assert_eq!(k("open claude jouet", &c), claude);
    assert_eq!(k("open claude due", &c), claude);
    assert_eq!(k("open claude", &c), claude);
    // "open Claude Duet" must never be heard as the reopen command.
    assert_ne!(k("Open Claude Duet", &c), one_key("ctrl+shift+t", 1));
}

#[test]
fn open_jarvis_does_nothing() {
    let f = match_text("open Jarvis", &Context::new(), Instant::now()).unwrap();
    assert!(f.actions.is_empty());
}

#[test]
fn open_app_and_not_an_app() {
    let c = Context::new();
    assert_eq!(k("Open Spotify", &c), Some(vec![("launch:Spotify".to_string(), 1)]));
    assert_eq!(k("open my latest email from Jackson", &c), None);
    assert_eq!(k("open the file budget.xlsx", &c), None);
    // An app we do not know is launched strictly (a miss falls back to Claude).
    let f = match_text("open blender", &c, Instant::now()).unwrap();
    assert_eq!(f.actions, vec![FastAction::Launch { name: "blender".into(), strict: true }]);
}

#[test]
fn simple_keys() {
    let c = Context::new();
    assert_eq!(k("new tab", &c), one_key("ctrl+t", 1));
    assert_eq!(k("go back", &c), one_key("alt+Left", 1));
    assert_eq!(k("Refresh the page.", &c), one_key("F5", 1));
    assert_eq!(k("next tab", &c), one_key("ctrl+Tab", 1));
    assert_eq!(k("copy", &c), one_key("ctrl+c", 1));
    assert_eq!(k("minimise", &c), one_key("super+Down", 2));
    assert_eq!(k("scroll down", &c).unwrap()[0].0, "scroll:down");
    assert_eq!(k("scroll up a lot", &c).unwrap()[0].0, "scroll:up");
}

#[test]
fn type_keeps_the_original_words() {
    let c = Context::new();
    assert_eq!(k("type hello there", &c), Some(vec![("type:hello there".to_string(), 1)]));
}

#[test]
fn real_tasks_go_to_claude() {
    let c = Context::new();
    assert_eq!(k("find the cheapest flight to Melbourne next week and book it", &c), None);
    assert_eq!(k("write an email to Jackson about the drafts and send it", &c), None);
    assert_eq!(k("", &c), None);
}

#[test]
fn again_repeats_the_last_command() {
    let mut c = Context::new();
    assert_eq!(k("again", &c), None, "nothing to repeat yet");
    say("close tab", &mut c);
    assert_eq!(k("again", &c), one_key("ctrl+w", 1));
    let f = match_text("again", &c, Instant::now()).unwrap();
    assert_eq!(f.said, "closed 1 tab again");
    let later = Instant::now() + Duration::from_secs(400);
    assert_eq!(match_text("again", &c, later), None, "again expires");
}

#[test]
fn history_is_kept_short() {
    let mut c = Context::new();
    for _ in 0..12 {
        say("new tab", &mut c);
    }
    assert_eq!(c.recent().lines().count(), 8);
}

#[test]
fn matching_is_fast() {
    let mut c = Context::new();
    say("close three tabs", &mut c);
    let start = Instant::now();
    for _ in 0..1000 {
        let _ = match_text("close three tabs", &c, Instant::now());
    }
    // 0.5 ms each in the Python test; debug builds on a slow CI box get 5 ms.
    assert!(start.elapsed() < Duration::from_secs(5));
}

#[test]
fn find_on_page_runs_locally_and_leaves_places_and_apps_alone() {
    let c = Context::new();
    let f = match_text("Scroll down to the recipe on both tabs.", &c, Instant::now()).unwrap();
    assert_eq!(f.said, "scrolled to recipe on both tabs");
    assert_eq!(f.actions.len(), 9, "{:?}", f.actions);
    assert_eq!(f.actions[1], FastAction::Type("recipe".into()));
    let one = match_text("Jarvis, scroll to the ingredients section please", &c, Instant::now()).unwrap();
    assert_eq!(one.said, "scrolled to ingredients");
    assert_eq!(one.actions.len(), 4);
    // planted: places, vague targets, apps and plain scrolling are not finds
    for p in ["scroll to the top", "scroll down to the bottom of the page", "scroll down", "go to youtube", "scroll to it", "scroll down to the recipe and then open youtube"] {
        assert!(match_text(p, &c, Instant::now()).is_none_or(|f| !f.said.starts_with(crate::commands::FIND_SAID)), "{p}");
    }
}
