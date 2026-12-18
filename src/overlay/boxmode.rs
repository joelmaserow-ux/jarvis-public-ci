//! The one box for talking or typing (Skydive parity #2): wording and draft editing, pure and unit tested.

use super::menu::PillView;

pub const HINT_TYPING: &str = "Type here. Ctrl+D: talk";
pub const HINT_VOICE: &str = "Listening... Ctrl+D: type";
pub const HINT_VOICE_DRAFT: &str = "Ctrl+D: type (draft kept)";
pub const STATUS_TYPING: &str = "Typing";
/// What the box can show of a long draft: its end, where the caret is.
pub const FIELD_CHARS: usize = 24;
pub const MAX_DRAFT: usize = 2000;

/// The text field while typing: the end of the draft with a caret, or the hint when empty.
pub fn typing_field(draft: &str) -> (String, bool) {
    if draft.is_empty() {
        return (HINT_TYPING.into(), false);
    }
    let chars: Vec<char> = draft.chars().collect();
    let shown: String = if chars.len() > FIELD_CHARS {
        std::iter::once('\u{2026}').chain(chars[chars.len() - (FIELD_CHARS - 1)..].iter().copied()).collect()
    } else {
        draft.to_string()
    };
    (format!("{shown}|"), true)
}

/// Adjusts the voice pill's wording for the box: typing mode shows the draft, voice mode says how to switch.
pub fn adjust(view: &mut PillView, listening: bool, typing: bool, draft: &str, hearing: bool) {
    if !listening {
        return;
    }
    if typing {
        view.status = Some(STATUS_TYPING.into());
        view.field = Some(typing_field(draft));
        return;
    }
    // Voice mode: keep heard words and notes, but the idle "Listening..." line also teaches Ctrl+D.
    if let Some((text, _)) = &view.field
        && (text == "Listening..." && !hearing)
    {
        let hint = if draft.is_empty() { HINT_VOICE } else { HINT_VOICE_DRAFT };
        view.field = Some((hint.into(), true));
    }
}

/// Appends typed text to a draft, dropping control characters, within the cap.
pub fn push_text(draft: &mut String, text: &str) {
    for c in text.chars().filter(|c| !c.is_control()) {
        if draft.chars().count() < MAX_DRAFT {
            draft.push(c);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn voice_view() -> PillView {
        PillView { status: Some("Listening".into()), field: Some(("Listening...".into(), true)) }
    }

    #[test]
    fn typing_shows_hint_then_draft_with_caret() {
        assert_eq!(typing_field(""), (HINT_TYPING.into(), false));
        assert_eq!(typing_field("hello"), ("hello|".into(), true));
        let long = typing_field(&"a".repeat(60));
        assert_eq!(long.0.chars().count(), FIELD_CHARS + 1);
        assert!(long.0.starts_with('\u{2026}'));
    }

    #[test]
    fn voice_mode_teaches_ctrl_d_and_mentions_a_kept_draft() {
        let mut v = voice_view();
        adjust(&mut v, true, false, "", false);
        assert_eq!(v.field.unwrap().0, HINT_VOICE);
        let mut v = voice_view();
        adjust(&mut v, true, false, "half a thought", false);
        assert_eq!(v.field.unwrap().0, HINT_VOICE_DRAFT);
    }

    #[test]
    fn heard_words_and_closed_box_are_left_alone() {
        let mut v = PillView { status: None, field: Some(("\u{201c}open it\u{201d}".into(), true)) };
        adjust(&mut v, true, false, "x", false);
        assert_eq!(v.field.as_ref().unwrap().0, "\u{201c}open it\u{201d}");
        let mut closed = PillView { status: None, field: Some(("Press Ctrl+Space or tap to talk".into(), false)) };
        let before = closed.clone();
        adjust(&mut closed, false, true, "draft", false);
        assert_eq!(closed, before, "a closed box shows nothing of the draft");
    }

    #[test]
    fn typing_mode_replaces_status_and_field() {
        let mut v = voice_view();
        adjust(&mut v, true, true, "abc", false);
        assert_eq!(v.status.as_deref(), Some(STATUS_TYPING));
        assert_eq!(v.field.unwrap().0, "abc|");
    }

    #[test]
    fn control_characters_never_enter_the_draft() {
        let mut d = String::new();
        push_text(&mut d, "a\u{4}b\n");
        assert_eq!(d, "ab");
    }
}
