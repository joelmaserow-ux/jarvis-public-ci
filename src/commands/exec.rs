//! Runs a `Fast` command on the desktop. The guard checks the front window before every action.

use std::time::Duration;

use super::{Fast, FastAction, guard, guard::Verdict, launcher};
use tokio_util::sync::CancellationToken;

use crate::desktop::{CaptureRequest, DesktopBackend, NormPoint, Primitive, stream};

#[derive(Debug, PartialEq, Eq)]
pub enum Outcome {
    Done,
    /// The guard stopped it; the text says why. Not handed to Claude.
    Blocked(String),
    /// A strict launch found no matching app: hand the sentence to Claude instead.
    NoSuchApp(String),
    Failed(String),
}

/// Key names the router uses that the desktop backends spell differently.
pub fn backend_key(name: &str) -> &str {
    match name {
        "plus" => "=",
        "minus" => "-",
        other => other,
    }
}

pub async fn run(desktop: &dyn DesktopBackend, fast: &Fast) -> Outcome {
    run_checked(desktop, fast, stream::settle_enabled()).await
}

/// FIX-CLASS fast-done-unchecked (1.6.48, K26 on Windows 22 Dec 2026): "scroll down to the recipe on both tabs" searched the second tab
/// before its page had caught up; nothing scrolled there and Jarvis still said it had. With `check` on, a tab switch waits for the page to
/// appear, a search is looked at afterwards, tried once more if the page did not move, and then handed to Claude instead of being called done.
/// OWNER: commands/exec.rs TEST: cargo test --lib a_search_
async fn run_checked(desktop: &dyn DesktopBackend, fast: &Fast, check: bool) -> Outcome {
    let mut rest = &fast.actions[..];
    let mut switched = false;
    while let Some(first) = rest.first() {
        let find = check && is_find(rest);
        let (now, later) = rest.split_at(if find { 4 } else { 1 });
        rest = later;
        let result = if find {
            search(desktop, now, switched).await
        } else if check && !rest.is_empty() && matches!(first, FastAction::Key { keys, .. } if is_tab_switch(keys)) {
            switched = true;
            switch_tab(desktop, now).await
        } else {
            steps(desktop, now).await
        };
        if result != Outcome::Done {
            return result;
        }
    }
    Outcome::Done
}

fn is_tab_switch(keys: &str) -> bool {
    matches!(keys, "ctrl+tab" | "ctrl+shift+tab" | "ctrl+pageup" | "ctrl+pagedown")
}

async fn steps(desktop: &dyn DesktopBackend, actions: &[FastAction]) -> Outcome {
    for action in actions {
        match step(desktop, action).await {
            Outcome::Done => {}
            other => return other,
        }
    }
    Outcome::Done
}

/// Switch tabs and wait for the page. Any change counts (two pages may look alike), but it must then hold still for longer: the tab strip
/// changes before the page does, and a page still appearing during a search would look like a scroll.
async fn switch_tab(desktop: &dyn DesktopBackend, keys: &[FastAction]) -> Outcome {
    let Some(before) = look(desktop).await else { return Outcome::Failed("no look at the screen".into()) };
    match steps(desktop, keys).await {
        Outcome::Done if appeared(desktop, &before, 1, stream::LOAD_EQUAL, 2 * PAGE_WAIT).await => Outcome::Done,
        Outcome::Done => Outcome::Failed("the other tab did not appear".into()),
        other => other,
    }
}

/// Search the page and check that it moved. If it did not, one more go:
/// * on the tab he was on, from the top, so a page already at the word is told from one without it;
/// * after a switch, in the tab on the other side: "both tabs" may mean the one to the right.
async fn search(desktop: &dyn DesktopBackend, find: &[FastAction], switched: bool) -> Outcome {
    let key = |keys: &str, repeat| [FastAction::Key { keys: keys.into(), repeat }];
    for again in [false, true] {
        if again {
            let moved = if switched { switch_tab(desktop, &key("ctrl+tab", 2)).await } else { steps(desktop, &key("ctrl+home", 1)).await };
            if moved != Outcome::Done {
                return moved;
            }
            tokio::time::sleep(Duration::from_millis(200)).await;
        }
        let Some(before) = look(desktop).await else { return Outcome::Failed("no look at the screen".into()) };
        match steps(desktop, find).await {
            Outcome::Done if appeared(desktop, &before, MOVED_CELLS, stream::SETTLE_EQUAL, PAGE_WAIT).await => return Outcome::Done,
            Outcome::Done => {}
            other => return other,
        }
    }
    Outcome::Failed("the search did not move the page".into())
}

/// Ctrl+F, words, Enter, Escape: one search on the page.
fn is_find(actions: &[FastAction]) -> bool {
    let key = |a: &FastAction, k: &str| matches!(a, FastAction::Key { keys, .. } if keys == k);
    matches!(actions, [f, FastAction::Type(_), e, x, ..] if key(f, "ctrl+f") && key(e, "enter") && key(x, "escape"))
}

/// Cells (of 64x36) that must differ before a page counts as moved: a highlighted word is one or two, a scroll is hundreds.
const MOVED_CELLS: usize = 40;
/// Longest wait for a page to appear or move.
const PAGE_WAIT: Duration = Duration::from_millis(1500);
/// Never give up before this many looks: on a struggling machine each look is slow too.
const PAGE_LOOKS: usize = 15;

async fn look(desktop: &dyn DesktopBackend) -> Option<Vec<u8>> {
    let seen = desktop.observe(CaptureRequest { monitor_id: None, max_size: Some((640, 360)) }).await.ok()?;
    Some(stream::grey_grid(&seen.frame))
}

/// Wait until at least `cells` cells differ from `before` and the screen then holds still for `still` looks. False when it never changed.
async fn appeared(desktop: &dyn DesktopBackend, before: &[u8], cells: usize, still: usize, wait: Duration) -> bool {
    let differ = |a: &[u8], b: &[u8]| a.iter().zip(b).filter(|(p, q)| p.abs_diff(**q) >= stream::CELL_DIFF).count();
    let start = tokio::time::Instant::now();
    let (mut last, mut moved, mut equal): (Option<Vec<u8>>, bool, usize) = (None, false, 0);
    let mut looks = 0;
    while start.elapsed() < wait || looks < PAGE_LOOKS {
        looks += 1;
        if let Some(now) = look(desktop).await {
            moved = differ(before, &now) >= cells;
            equal = if last.as_ref().is_some_and(|l| differ(l, &now) == 0) { equal + 1 } else { 1 };
            if moved && equal >= still {
                return true;
            }
            last = Some(now);
        }
        tokio::time::sleep(stream::SETTLE_GAP).await;
    }
    moved
}

async fn step(desktop: &dyn DesktopBackend, action: &FastAction) -> Outcome {
    {
        // One small observation per action: it names the front window for the guard and gives
        // `apply` the observation id it needs. The frame itself is not used.
        let observation = match desktop
            .observe(CaptureRequest { monitor_id: None, max_size: Some((64, 64)) })
            .await
        {
            Ok(o) => o,
            Err(e) => return Outcome::Failed(e.to_string()),
        };
        let title = observation
            .active_window
            .as_ref()
            .map(|w| w.title.clone())
            .unwrap_or_default();
        match guard::check(action, &title) {
            Verdict::Ok => {}
            Verdict::Refuse(why) | Verdict::Halt(why) => return Outcome::Blocked(why),
        }
        let result = match action {
            FastAction::Key { keys, repeat } => {
                let chord: Vec<String> = keys.split('+').map(|k| backend_key(k).to_string()).collect();
                let mut result = Ok(());
                for _ in 0..*repeat {
                    if let Err(e) = desktop
                        .apply(
                            observation.observation_id,
                            Primitive::Key { chord: chord.clone() },
                            CancellationToken::new(),
                        )
                        .await
                    {
                        result = Err(e.to_string());
                        break;
                    }
                    // FIX-CLASS fast-keys-outrun-focus (1.6.8, K9 1.6.2/1.6.7): Ctrl+F's find bar and a tab switch
                    // need time to take focus; typing 50 ms after Ctrl+F missed the find bar on one tab and the recipe
                    // stayed unscrolled. OWNER: commands/exec.rs TEST: cargo test --lib settle_after_
                    tokio::time::sleep(Duration::from_millis(settle_after(keys))).await;
                }
                result
            }
            FastAction::Scroll { up, amount } => desktop
                .apply(
                    observation.observation_id,
                    Primitive::Scroll {
                        target: NormPoint { x: 0.5, y: 0.5 },
                        delta: *amount as i32 * if *up { 1 } else { -1 },
                    },
                    CancellationToken::new(),
                )
                .await
                .map(drop)
                .map_err(|e| e.to_string()),
            FastAction::Type(text) => desktop
                .apply(
                    observation.observation_id,
                    Primitive::Text(text.clone()),
                    CancellationToken::new(),
                )
                .await
                .map(drop)
                .map_err(|e| e.to_string()),
            FastAction::Launch { name, strict } => {
                let (name, exact) = (name.clone(), *strict);
                match tokio::task::spawn_blocking(move || launch(&name, exact)).await {
                    Ok(Ok(_)) => Ok(()),
                    Ok(Err(e)) if *strict => return Outcome::NoSuchApp(e),
                    Ok(Err(e)) => Err(e),
                    Err(e) => Err(e.to_string()),
                }
            }
        };
        if let Err(e) = result {
            return Outcome::Failed(e);
        }
    }
    Outcome::Done
}

#[cfg(target_os = "windows")]
fn launch(name: &str, exact: bool) -> Result<String, String> {
    launcher::launch(name, exact)
}

#[cfg(not(target_os = "windows"))]
fn launch(name: &str, _exact: bool) -> Result<String, String> {
    let _ = launcher::best_match;
    Err(format!("launching '{name}' is Windows only"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn zoom_keys_map_to_the_backend_spelling() {
        assert_eq!(backend_key("plus"), "=");
        assert_eq!(backend_key("minus"), "-");
        assert_eq!(backend_key("ctrl"), "ctrl");
    }
}

/// How long to wait after a key chord before the next action: focus-moving chords get time to land.
pub fn settle_after(keys: &str) -> u64 {
    match keys.to_ascii_lowercase().as_str() {
        "ctrl+f" | "ctrl+l" | "ctrl+t" => 250,
        "ctrl+tab" | "ctrl+shift+tab" | "ctrl+pageup" | "ctrl+pagedown" | "enter" => 200,
        _ => 30,
    }
}

#[cfg(test)]
mod settle_tests {
    use super::settle_after;
    #[test]
    fn settle_after_find_and_tab_switch_wait_for_focus() {
        assert!(settle_after("ctrl+f") >= 200);
        assert!(settle_after("ctrl+shift+tab") >= 150);
        assert_eq!(settle_after("ctrl+w"), 30);
    }
}

#[cfg(test)]
mod slow_tab_tests {
    use super::*;
    use crate::desktop::{fake::FakeDesktop, *};
    use futures::{future::BoxFuture, stream::BoxStream};
    use std::sync::{Arc, Mutex};
    use std::time::Instant;

    /// A row of tabs. After a switch the new page appears (and answers a search) only once the screen has been looked at `slow` times: counted
    /// in looks, not milliseconds, so a busy machine cannot change the outcome. The unchecked way looks 3 times before it presses Enter.
    struct Tabs {
        fake: FakeDesktop,
        slow: usize,
        state: Arc<Mutex<Row>>,
    }
    struct Row {
        front: usize,
        tabs: Vec<(bool, bool)>, // has the word, is scrolled to it
        wait: usize,             // looks left until the front page is there
    }
    impl Tabs {
        fn new(slow: usize, front: usize, tabs: &[(bool, bool)]) -> Self {
            let small = MonitorInfo { id: "primary".into(), bounds: Rect { x: 0, y: 0, width: 320, height: 180 }, scale_factor: 1.0, primary: true };
            let state = Arc::new(Mutex::new(Row { front, tabs: tabs.to_vec(), wait: 0 }));
            let t = Self { fake: FakeDesktop::with_monitors(vec![small]).unwrap(), slow, state };
            t.draw();
            t
        }
        fn draw(&self) {
            let s = self.state.lock().unwrap();
            if s.wait == 0 {
                let shade = 40 + 30 * s.front as u8 + if s.tabs[s.front].1 { 100 } else { 0 };
                self.fake.set_frame(image::RgbaImage::from_pixel(320, 180, image::Rgba([shade, shade, shade, 255]))).unwrap();
            }
        }
        fn scrolled(&self) -> Vec<bool> {
            self.state.lock().unwrap().tabs.iter().map(|t| t.1).collect()
        }
    }
    impl DesktopBackend for Tabs {
        fn observe(&self, request: CaptureRequest) -> BoxFuture<'_, Result<Observation, DesktopError>> {
            {
                let mut s = self.state.lock().unwrap();
                s.wait = s.wait.saturating_sub(1);
            }
            self.draw();
            self.fake.observe(request)
        }
        fn apply(&self, id: u64, primitive: Primitive, cancel: CancellationToken) -> BoxFuture<'_, Result<Receipt, DesktopError>> {
            if let Primitive::Key { chord } = &primitive {
                let mut s = self.state.lock().unwrap();
                let (front, n, ready) = (s.front, s.tabs.len(), s.wait == 0);
                match chord.join("+").as_str() {
                    "ctrl+shift+tab" => (s.front, s.wait) = ((front + n - 1) % n, self.slow),
                    "ctrl+tab" => (s.front, s.wait) = ((front + 1) % n, self.slow),
                    "ctrl+home" => s.tabs[front].1 = false,
                    "enter" if ready && s.tabs[front].0 => s.tabs[front].1 = true,
                    _ => {}
                }
            }
            self.fake.apply(id, primitive, cancel)
        }
        fn events(&self) -> BoxStream<'static, Result<InputEvent, DesktopError>> {
            self.fake.events()
        }
        fn release_all_inputs(&self) -> BoxFuture<'_, Result<(), DesktopError>> {
            self.fake.release_all_inputs()
        }
        fn capabilities(&self) -> Capabilities {
            self.fake.capabilities()
        }
    }

    fn both_tabs() -> Fast {
        let ctx = crate::commands::Context::default();
        crate::commands::match_text("scroll down to the recipe on both tabs", &ctx, Instant::now()).expect("an instant command")
    }
    const RECIPE: (bool, bool) = (true, false);
    const BLANK: (bool, bool) = (false, false);

    #[tokio::test]
    async fn a_search_on_a_slow_tab_is_waited_for_and_really_scrolls() {
        // the old way: called done with the second tab never scrolled
        let old = Tabs::new(6, 1, &[RECIPE, RECIPE]);
        assert_eq!(run_checked(&old, &both_tabs(), false).await, Outcome::Done);
        assert_eq!(old.scrolled(), [false, true]);
        let new = Tabs::new(6, 1, &[RECIPE, RECIPE]);
        assert_eq!(run_checked(&new, &both_tabs(), true).await, Outcome::Done);
        assert_eq!(new.scrolled(), [true, true]);
    }

    #[tokio::test]
    async fn a_search_on_both_tabs_finds_the_one_to_the_right_too() {
        let old = Tabs::new(0, 1, &[BLANK, RECIPE, RECIPE]);
        assert_eq!(run_checked(&old, &both_tabs(), false).await, Outcome::Done);
        assert_eq!(old.scrolled(), [false, true, false], "the old way searched the blank tab and called it done");
        let new = Tabs::new(0, 1, &[BLANK, RECIPE, RECIPE]);
        assert_eq!(run_checked(&new, &both_tabs(), true).await, Outcome::Done);
        assert_eq!(new.scrolled(), [false, true, true]);
    }

    #[tokio::test]
    async fn a_search_on_a_page_already_at_the_word_is_done() {
        let there = Tabs::new(0, 1, &[RECIPE, (true, true)]);
        assert_eq!(run_checked(&there, &both_tabs(), true).await, Outcome::Done);
        assert_eq!(there.scrolled(), [true, true]);
    }

    #[tokio::test]
    async fn a_search_on_a_tab_that_never_appears_is_handed_on() {
        let stuck = Tabs::new(usize::MAX, 1, &[RECIPE, RECIPE]);
        assert!(matches!(run_checked(&stuck, &both_tabs(), true).await, Outcome::Failed(_)));
    }

    #[tokio::test]
    async fn a_search_that_moves_nothing_is_handed_on_not_called_done() {
        for tabs in [[BLANK, BLANK], [BLANK, RECIPE]] {
            let none = Tabs::new(0, 1, &tabs);
            assert!(matches!(run_checked(&none, &both_tabs(), true).await, Outcome::Failed(_)));
        }
    }
}
