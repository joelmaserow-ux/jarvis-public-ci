//! Jarvis 1.6.24-draw (A2279, Joel 21 Dec 2026 8:30am: "I think the see-through drawing window would be a good idea").
//! "Show me where to click ..." draws on the see-through layer (boxes, arrows, a short label) instead of acting,
//! and the drawings STAY until the person clicks, presses Escape / closes Jarvis, or Jarvis clears them himself.
//! FOUNDER-RULE Joel 21 Dec 2026 11:01am: "I don't want the drawings to fade away unless I click and unless I hit Escape and close Jarvis down (or Jarvis erases them himself or fades them away himself)" / "I do not want it to disappear automatically without me telling it to or me making it disappear". No timer. The layer itself is the click-through drawing layer that was already
//! there (overlay/win32.rs, WS_EX_TRANSPARENT: every click falls through to the app underneath).
//! FIX-CLASS show-me-must-not-act: while a show-me task is active the action gate refuses every click, key, scroll,
//! drag and typed text (control/owner.rs submit), whatever the model asks for. OWNER: control/owner.rs submit
//! TEST: cargo test --lib showme
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::time::{Duration, SystemTime, UNIX_EPOCH};


/// A show-me task blocks acting for at most this long (a lost "end" can never block Jarvis for good).
const MAX_ACTIVE: Duration = Duration::from_secs(90);

static UNTIL_MS: AtomicU64 = AtomicU64::new(0);
/// A show-me drawing is on screen (set by the control owner, cleared when it is taken down).
static DRAWN: AtomicBool = AtomicBool::new(false);


fn now_ms() -> u64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map(|d| d.as_millis() as u64).unwrap_or(0)
}

/// Whether these words ask Jarvis to point at something instead of doing it.
pub fn read(text: &str) -> bool {
    let lower = text.to_lowercase();
    let words: Vec<&str> = lower
        .split(|c: char| !(c.is_alphanumeric() || c == '\''))
        .filter(|w| !w.is_empty() && *w != "jarvis" && *w != "please" && *w != "can" && *w != "you")
        .collect();
    let joined = words.join(" ");
    ["show me where ", "show me how to ", "show me how do i ", "show me which ", "show me what to ", "point out ", "point to ", "point at "]
        .iter()
        .any(|p| joined.starts_with(p))
        || (joined.starts_with("show me the ")
            && ["button", "icon", "menu", "link", "tab", "field", "option", "setting"].iter().any(|k| joined.contains(k)))
}

/// The words Claude gets: the person's own words plus the show-me rule.
pub fn instruction(text: &str) -> String {
    format!(
        "[SHOW-ME MODE: the person wants to be SHOWN, not for you to act. Any drawing from before has been cleared from the screen, so ALWAYS draw again now even if you drew this before: take one screenshot, then draw with the annotate tool: a box round what to click, an arrow to it, and a short label (under 6 words) saying what it is. Never click, press keys, scroll or type; those are blocked. After drawing, reply in one short sentence. The drawing stays until the person clicks or presses Escape.]\n{text}"
    )
}

pub fn begin() {
    UNTIL_MS.store(now_ms() + MAX_ACTIVE.as_millis() as u64, Ordering::SeqCst);
}

pub fn end() {
    UNTIL_MS.store(0, Ordering::SeqCst);
}

pub fn active() -> bool {
    now_ms() < UNTIL_MS.load(Ordering::SeqCst)
}

pub fn set_drawn(on: bool) {
    DRAWN.store(on, Ordering::SeqCst);
}

pub fn drawn() -> bool {
    DRAWN.load(Ordering::SeqCst)
}

/// The reply sent back to the model when it tries to act in show-me mode.
pub const REFUSED: &str = "Show-me mode: do not act. Draw a box, arrow or label on the screen instead.";

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn show_me_phrases_are_read() {
        for said in ["Show me where to click to open a new tab", "Jarvis, show me how to save this file.", "please show me which button prints", "point out the search box", "Can you show me where the settings are", "show me the share button"] {
            assert!(read(said), "{said}");
        }
        for said in ["open youtube", "show me cats on youtube", "draw a rocket", "show me", "show me the weather", "show me the recipe for cake", "scroll down", "click the blue button"] {
            assert!(!read(said), "{said}");
        }
    }

    #[test]
    fn active_ends_and_never_sticks() {
        end();
        assert!(!active());
        begin();
        assert!(active());
        end();
        assert!(!active());
    }

    #[test]
    fn instruction_always_draws_fresh() {
        // 1.6.25 round 2: after a click cleared the drawing, a repeat ask got words only ("the boxed plus button").
        let s = instruction("show me where to click");
        assert!(s.contains("ALWAYS draw again"));
    }

    #[test]
    fn instruction_says_drawings_stay() {
        let s = instruction("show me where to click");
        assert!(!s.contains("fades"));
    }

    #[test]
    fn instruction_keeps_the_words_and_forbids_acting() {
        let s = instruction("show me where to click");
        assert!(s.contains("show me where to click") && s.contains("Never click"));
    }
}
