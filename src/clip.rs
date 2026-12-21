//! 1.6.20 (Joel 20 Dec 2026, idea 23 "use what I copied"): when the words point at the clipboard
//! ("what I copied", "the clipboard", "this text I copied"), the copied text goes to Claude with the task,
//! so "turn what I copied into a reply" or "make this shorter" works without pasting anything first.

use std::sync::LazyLock;

use regex::Regex;

static MENTIONS: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"(?i)\b(what i(?:'ve| have)? (?:just )?copied|(?:the |my )?clipboard|(?:the |this )?(?:text|thing|stuff|bit) i (?:just )?copied|copied text|i just copied)\b").unwrap()
});

/// Longest clipboard text sent along (characters).
const MAX: usize = 6000;

pub fn mentions_clipboard(task: &str) -> bool {
    MENTIONS.is_match(task)
}

/// The task with the copied text attached, when it asks for it and there is text on the clipboard.
pub fn with_clipboard(task: String) -> String {
    if !mentions_clipboard(&task) {
        return task;
    }
    match read_text() {
        Some(text) if !text.trim().is_empty() => attach(task, &text),
        _ => task,
    }
}

fn attach(task: String, text: &str) -> String {
    let text: String = text.chars().take(MAX).collect();
    format!(
        "{task}\n[The text the person copied (clipboard), to use for this task: <<<{text}>>> When the result is new text, \
put it where they are working (type it into the box in front of them), or if there is no box, say it in your reply.]"
    )
}

#[cfg(target_os = "windows")]
fn read_text() -> Option<String> {
    use windows_sys::Win32::System::{
        DataExchange::{CloseClipboard, GetClipboardData, OpenClipboard},
        Memory::{GlobalLock, GlobalUnlock},
    };
    const CF_UNICODETEXT: u32 = 13;
    if crate::testhook::enabled() {
        return std::env::var("JARVIS_TEST_CLIPBOARD").ok();
    }
    // SAFETY: standard clipboard read; the handle is locked only while copied out, then everything is released.
    unsafe {
        if OpenClipboard(std::ptr::null_mut()) == 0 {
            return None;
        }
        let mut out = None;
        let handle = GetClipboardData(CF_UNICODETEXT);
        if !handle.is_null() {
            let ptr = GlobalLock(handle) as *const u16;
            if !ptr.is_null() {
                let mut len = 0usize;
                while *ptr.add(len) != 0 && len < 1_000_000 {
                    len += 1;
                }
                out = Some(String::from_utf16_lossy(std::slice::from_raw_parts(ptr, len)));
                GlobalUnlock(handle);
            }
        }
        CloseClipboard();
        out
    }
}

#[cfg(not(target_os = "windows"))]
fn read_text() -> Option<String> {
    None
}

/// The clipboard text now, if any.
pub fn read_clipboard() -> Option<String> {
    read_text()
}

/// 1.6.44 idea 36: put text on the clipboard ("copy that text"). True when it worked.
#[cfg(target_os = "windows")]
pub fn write_text(text: &str) -> bool {
    use windows_sys::Win32::System::{
        DataExchange::{CloseClipboard, EmptyClipboard, OpenClipboard, SetClipboardData},
        Memory::{GMEM_MOVEABLE, GlobalAlloc, GlobalLock, GlobalUnlock},
    };
    const CF_UNICODETEXT: u32 = 13;
    let wide: Vec<u16> = text.encode_utf16().chain(std::iter::once(0)).collect();
    // SAFETY: standard clipboard write; the block is sized for the text and its end mark, locked only while copied into,
    // and ownership passes to Windows when SetClipboardData succeeds.
    unsafe {
        if OpenClipboard(std::ptr::null_mut()) == 0 {
            return false;
        }
        EmptyClipboard();
        let block = GlobalAlloc(GMEM_MOVEABLE, wide.len() * 2);
        if block.is_null() {
            CloseClipboard();
            return false;
        }
        let ptr = GlobalLock(block) as *mut u16;
        if ptr.is_null() {
            CloseClipboard();
            return false;
        }
        std::ptr::copy_nonoverlapping(wide.as_ptr(), ptr, wide.len());
        GlobalUnlock(block);
        let ok = !SetClipboardData(CF_UNICODETEXT, block).is_null();
        CloseClipboard();
        ok
    }
}

#[cfg(not(target_os = "windows"))]
pub fn write_text(_text: &str) -> bool {
    false
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_clipboard_words_attach_the_copied_text() {
        assert!(mentions_clipboard("turn what I copied into a reply"));
        assert!(mentions_clipboard("make the text I just copied shorter"));
        assert!(mentions_clipboard("paste my clipboard into an email to Jon"));
        assert!(!mentions_clipboard("open chrome"));
        assert!(!mentions_clipboard("copy this paragraph"));
        let t = attach("summarise what I copied".into(), "hello world");
        assert!(t.starts_with("summarise what I copied\n") && t.contains("<<<hello world>>>"));
    }
}
