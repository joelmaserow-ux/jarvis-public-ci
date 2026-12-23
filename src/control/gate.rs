//! Destructive proposals are held before any motor or native action runs.
use super::*;

const REPEAT_ACTION_LIMIT: usize = 4;
const REPEAT_CLICK_TOLERANCE: f64 = 0.008 + 1e-9;

#[derive(Default)]
pub(super) struct RepeatGuard {
    last: Option<Update>,
    streak: usize,
}

impl RepeatGuard {
    pub(super) fn blocks(&mut self, update: &Update) -> bool {
        if self
            .last
            .as_ref()
            .is_some_and(|last| identical(last, update))
        {
            self.streak = self.streak.saturating_add(1);
        } else {
            self.streak = 1;
        }
        self.last = Some(update.clone());
        self.streak >= REPEAT_ACTION_LIMIT
    }

    pub(super) fn reset(&mut self) {
        *self = Self::default();
    }
}

fn identical(a: &Update, b: &Update) -> bool {
    match (a, b) {
        (
            Update::Ready(Action::Click {
                target: Target::Point(a),
                button: a_button,
                count: a_count,
            }),
            Update::Ready(Action::Click {
                target: Target::Point(b),
                button: b_button,
                count: b_count,
            }),
        ) => {
            a_button == b_button
                && a_count == b_count
                && (a.x - b.x).abs() <= REPEAT_CLICK_TOLERANCE
                && (a.y - b.y).abs() <= REPEAT_CLICK_TOLERANCE
        }
        _ => a == b,
    }
}

fn shell(text: &str) -> bool {
    text.to_ascii_lowercase()
        .split(|c: char| !c.is_ascii_alphanumeric() && c != '-')
        .any(|word| {
            matches!(
                word,
                "rm" | "rmdir"
                    | "del"
                    | "erase"
                    | "shred"
                    | "unlink"
                    | "mkfs"
                    | "dd"
                    | "wipefs"
                    | "truncate"
                    | "chmod"
                    | "chown"
                    | "chgrp"
                    | "setfacl"
                    | "remove-item"
                    | "diskpart"
                    | "icacls"
                    | "revoke"
                    | "grant"
            )
        })
}

/// FIX-CLASS ordinary-words-held-as-commands (1.6.49, Suite T 219: a sentence with "grant" in it was held for a click and
/// lost after 10 s). In TYPED text, words that are also plain English count only where a command starts: the start of a
/// line, or after ; | & sudo and the like. Words that are only ever commands still count anywhere.
/// OWNER: control/gate.rs TEST: cargo test --lib typed_
fn typed_command(text: &str) -> bool {
    const ENGLISH: &[&str] = &["grant", "revoke", "truncate", "erase", "dd", "del", "shred", "unlink"];
    let lower = text.to_ascii_lowercase();
    lower.split(['\n', ';', '|', '&', '`', '(', '{']).any(|part| {
        let mut words: Vec<&str> = part.split(|c: char| !c.is_ascii_alphanumeric() && c != '-').filter(|w| !w.is_empty()).collect();
        while words.first().is_some_and(|w| ["sudo", "cmd", "c", "k", "powershell", "pwsh", "-c", "-command", "xargs", "then", "do", "exec", "call"].contains(w)) {
            words.remove(0);
        }
        words.first().is_some_and(|w| ENGLISH.contains(w)) || words.iter().any(|w| !ENGLISH.contains(w) && shell(w))
    })
}

#[cfg(test)]
mod typed_tests {
    use super::typed_command;

    #[test]
    fn typed_ordinary_sentences_are_not_held() {
        for s in ["The council will grant us the permit on Friday.", "We stayed at the Hotel del Mar.", "Please revoke nothing, just say thanks."] {
            assert!(!typed_command(s), "{s}");
        }
    }

    #[test]
    fn typed_planted_commands_are_still_held() {
        for s in ["rm -rf /tmp/x", "del C:\\x.txt", "cmd /c del x", "echo hi; grant all on db to bob", "ls\nerase disk", "sudo dd if=/dev/zero", "powershell -Command Remove-Item x", "please rm it", "GRANT SELECT ON t TO u"] {
            assert!(typed_command(s), "{s}");
        }
    }
}

pub(super) fn destructive(label: &str) -> bool {
    label
        .to_ascii_lowercase()
        .split(|c: char| !c.is_ascii_alphanumeric())
        .any(|word| {
            matches!(
                word,
                "delete"
                    | "remove"
                    | "trash"
                    | "erase"
                    | "send"
                    | "submit"
                    | "purchase"
                    | "buy"
                    | "pay"
                    | "checkout"
                    | "publish"
                    | "grant"
                    | "revoke"
                    | "permissions"
                    | "permission"
                    | "approve"
                    | "allow"
            )
        })
}

/// Whether an update acts on the desktop (moves or clicks the pointer, presses
/// keys, types, opens or focuses things) as opposed to looking at it, drawing on
/// the HUD or stopping. Matched exhaustively, so a new kind of update has to be
/// placed on one side or the other.
pub(super) fn acts_on_desktop(update: &Update) -> bool {
    match update {
        Update::SemanticAction { .. } => true,
        Update::Ready(action) => match action {
            Action::Move { .. }
            | Action::Click { .. }
            | Action::Drag { .. }
            | Action::Scroll { .. }
            | Action::Key { .. }
            | Action::Text(_) => true,
            Action::Inspect { .. }
            | Action::Wait(_)
            | Action::Stop
            | Action::Circle { .. }
            | Action::Box { .. }
            | Action::Arrow { .. }
            | Action::Label { .. }
            | Action::Point { .. }
            | Action::Write { .. }
            | Action::Style(_)
            | Action::Clear => false,
        },
        Update::Begin(_) | Update::Delta(_) | Update::Cancelled(_) | Update::SceneDelta { .. } => {
            false
        }
    }
}

/// Skydive parity #8 (Joel 18 Dec 2026 spec): sending a message, a permanent delete or a purchase pauses
/// visibly for a few seconds with a Stop chance, then goes ahead. Typed shell commands and permission
/// changes still wait for a click. Password and card entry stay refused elsewhere (commands/guard.rs).
pub(super) const AUTO_PROCEED: Duration = Duration::from_secs(4);

pub(super) fn auto_proceeds(update: &Update) -> bool {
    fn permission(label: &str) -> bool {
        label
            .to_ascii_lowercase()
            .split(|c: char| !c.is_ascii_alphanumeric())
            .any(|w| matches!(w, "grant" | "revoke" | "permissions" | "permission" | "approve" | "allow"))
    }
    match update {
        Update::Ready(Action::Key { .. }) => true,
        Update::Ready(
            Action::Click { target: Target::Query(label), .. }
            | Action::Drag { to: Target::Query(label), .. },
        ) => !permission(label) && !shell(label),
        Update::SemanticAction { intent, target, expected_effect } => {
            intent != "clipboard_paste"
                && !shell(target)
                && ![intent, target, expected_effect].iter().any(|l| permission(l))
        }
        _ => false,
    }
}

pub(super) fn classify(update: &Update, review_id: u64, timeout: Duration) -> Gate {
    let review = match update {
        Update::Ready(Action::Key { chord }) => {
            if chord.is_empty() || chord.iter().any(|k| k.trim().is_empty()) {
                return Gate::Block("Empty key chord".into());
            }
            let chord = chord.join("+").to_ascii_lowercase();
            chord.split(['+', ' ']).any(|key| {
                matches!(key, "delete" | "del" | "backspace")
                    || (matches!(key, "enter" | "return") && chord.contains('+'))
            })
        }
        Update::Ready(Action::Text(text)) => typed_command(text),
        Update::Ready(
            Action::Click {
                target: Target::Query(label),
                ..
            }
            | Action::Drag {
                to: Target::Query(label),
                ..
            },
        ) => destructive(label),
        // 1.6.49: file jobs cannot delete or overwrite (files.rs), so a file named "delete me" needs no click.
        Update::SemanticAction { intent, .. } if intent == "files" => false,
        Update::SemanticAction {
            intent,
            target,
            expected_effect,
        } => {
            destructive(intent)
                || shell(target)
                || destructive(target)
                || destructive(expected_effect)
        }
        _ => false,
    };
    if review {
        Gate::Review {
            review_id,
            deadline: Instant::now() + timeout,
        }
    } else {
        Gate::Allow
    }
}

pub(super) fn summary(update: &Update) -> String {
    let detail = match update {
        Update::Ready(Action::Key { chord }) => chord.join("+"),
        Update::Ready(Action::Text(text)) => format!("Type {text}"),
        Update::Ready(Action::Click {
            target: Target::Query(label),
            ..
        }) => format!("Click {label}"),
        Update::Ready(Action::Drag {
            to: Target::Query(label),
            ..
        }) => format!("Drag to {label}"),
        Update::SemanticAction {
            expected_effect, ..
        } if destructive(expected_effect) => expected_effect.clone(),
        Update::SemanticAction { intent, target, .. } => format!("{intent} {target}"),
        _ => crate::ui_copy::STATUS_REVIEWING.to_owned(),
    };
    detail.split_whitespace().collect::<Vec<_>>().join(" ")
}

// The frozen observation has no element identity. Require the same focus,
// display layout and image, allowing only small per-channel capture noise.
// The human pointer can move independently of the target during confirmation.
/// Pixels allowed to change between the review frame and the confirm frame: a blinking text caret
/// (a few dozen pixels) must not cancel a Confirm, a new dialog or page (thousands) must. Small frames
/// allow nothing. Windows CI E8/G4 (job h47hq): the caret in the focused box tripped the check.
fn caret_allowance(pixels: usize) -> usize {
    (pixels / 4000).min(400)
}

fn changed_pixels(before: &image::RgbaImage, after: &image::RgbaImage) -> usize {
    const MAX_CHANNEL_DRIFT: u8 = 8;
    before
        .pixels()
        .zip(after.pixels())
        .filter(|(a, b)| a.0.iter().zip(b.0.iter()).any(|(x, y)| x.abs_diff(*y) > MAX_CHANNEL_DRIFT))
        .count()
}

pub(super) fn recheck(before: &Observation, after: &Observation) -> Gate {
    let pixels_moved = before.frame.dimensions() == after.frame.dimensions() && before.frame != after.frame && {
        let changed = changed_pixels(&before.frame, &after.frame);
        let total = (before.frame.width() * before.frame.height()) as usize;
        if changed > 0 {
            crate::testhook::log_always("drift", format!("changed={changed} allowed={}", caret_allowance(total)));
        }
        changed > caret_allowance(total)
    };
    if before.active_window != after.active_window {
        crate::testhook::log_always(
            "drift",
            format!("window {:?} -> {:?}", before.active_window.as_ref().map(|w| &w.title), after.active_window.as_ref().map(|w| &w.title)),
        );
    }
    if before.bounds != after.bounds
        || before.monitors != after.monitors
        || before.active_window != after.active_window
        || before.frame.dimensions() != after.frame.dimensions()
        || pixels_moved
    {
        Gate::Block(crate::ui_copy::ERR_DRIFT_CANCELLED.into())
    } else {
        Gate::Allow
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_blinking_caret_does_not_cancel_confirm_but_a_new_dialog_does() {
        let screen = image::RgbaImage::new(1024, 768);
        let mut caret = screen.clone();
        for y in 300..324 {
            for x in 500..502 {
                caret.get_pixel_mut(x, y).0 = [255, 255, 255, 255];
            }
        }
        assert!(changed_pixels(&screen, &caret) <= caret_allowance(1024 * 768));
        let mut dialog = screen.clone();
        for y in 300..360 {
            for x in 400..600 {
                dialog.get_pixel_mut(x, y).0 = [255, 255, 255, 255];
            }
        }
        assert!(changed_pixels(&screen, &dialog) > caret_allowance(1024 * 768));
        // A tiny frame allows nothing.
        assert_eq!(caret_allowance(64 * 48), 0);
    }

    fn click(x: f64, y: f64, button: MouseButton, count: u8) -> Update {
        Update::Ready(Action::Click {
            target: Target::Point(NormPoint { x, y }),
            button,
            count,
        })
    }

    #[test]
    fn neighboring_point_clicks_keep_the_streak_even_after_a_block() {
        let mut guard = RepeatGuard::default();
        for step in 0..5 {
            let offset = f64::from(step) * 0.004;
            let update = click(0.25 + offset, 0.5 - offset, MouseButton::Left, 1);
            assert_eq!(guard.blocks(&update), step >= 3);
        }

        let mut boundary = RepeatGuard::default();
        for step in 0..4 {
            let x = if step < 3 { 0.25 } else { 0.258 };
            assert_eq!(
                boundary.blocks(&click(x, 0.5, MouseButton::Left, 1)),
                step == 3
            );
        }
    }

    #[test]
    fn either_axis_button_or_count_can_break_a_point_click_streak() {
        let original = click(0.25, 0.5, MouseButton::Left, 1);
        for different in [
            click(0.259, 0.5, MouseButton::Left, 1),
            click(0.25, 0.509, MouseButton::Left, 1),
            click(0.25, 0.5, MouseButton::Right, 1),
            click(0.25, 0.5, MouseButton::Left, 2),
        ] {
            let mut guard = RepeatGuard::default();
            for _ in 0..3 {
                assert!(!guard.blocks(&original));
            }
            assert!(!guard.blocks(&different));
            assert!(!guard.blocks(&original));
        }
    }
}
