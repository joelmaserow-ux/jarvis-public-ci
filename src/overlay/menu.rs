//! The right-click menu and the settings window: pure geometry, hit testing and wording.
//! Nothing here touches Windows, so it is unit tested on every platform.

use super::{PillState, Rect, SettingsInfo, VoiceView};
use crate::settings::{ActionSpeed, ModelSpeed, SHORTCUTS, SPEEDS, Settings, Shortcut};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum MenuItem {
    ToggleListen,
    Settings,
    FollowMe,
    SendTest,
    Quit,
}

pub const ITEMS: [(MenuItem, &str); 5] = [
    (MenuItem::ToggleListen, "Listen / pause listening"),
    (MenuItem::Settings, "Settings and log..."),
    (MenuItem::FollowMe, "Follow me"),
    (MenuItem::SendTest, "Send last test to Alan"),
    (MenuItem::Quit, "Hide (Ctrl+Shift+Space wakes)"),
];

pub const MENU_WIDTH: u32 = 244;
pub const ITEM_HEIGHT: u32 = 34;
pub const MENU_PAD: u32 = 6;
/// Empty space kept between the pill and the menu.
pub const GAP: i32 = 8;

pub fn menu_size() -> (u32, u32) {
    (MENU_WIDTH, ITEM_HEIGHT * ITEMS.len() as u32 + 2 * MENU_PAD)
}

fn right(r: Rect) -> i32 {
    r.x.saturating_add_unsigned(r.width)
}

fn bottom(r: Rect) -> i32 {
    r.y.saturating_add_unsigned(r.height)
}

pub fn intersects(a: Rect, b: Rect) -> bool {
    a.x < right(b) && b.x < right(a) && a.y < bottom(b) && b.y < bottom(a)
}

fn clamp_into(rect: Rect, work: Rect) -> Rect {
    let width = rect.width.min(work.width);
    let height = rect.height.min(work.height);
    let max_x = right(work) - width as i32;
    let max_y = bottom(work) - height as i32;
    Rect {
        x: rect.x.clamp(work.x, max_x.max(work.x)),
        y: rect.y.clamp(work.y, max_y.max(work.y)),
        width,
        height,
    }
}

/// Where to open a menu of `size` for a right-click at `anchor` on `pill`, inside `work` (the
/// monitor's work area, so never under the taskbar). It always opens clear of the pill: below it if
/// that fits, otherwise above, otherwise beside it.
pub fn place_menu(pill: Rect, anchor: (i32, i32), size: (u32, u32), work: Rect) -> Rect {
    let (width, height) = (size.0.min(work.width), size.1.min(work.height));
    let h = height as i32;
    let w = width as i32;
    let x = anchor.0.clamp(work.x, (right(work) - w).max(work.x));
    let below = bottom(pill).saturating_add(GAP);
    if below + h <= bottom(work) {
        return Rect { x, y: below, width, height };
    }
    let above = pill.y.saturating_sub(GAP).saturating_sub(h);
    if above >= work.y {
        return Rect { x, y: above, width, height };
    }
    // No room above or below (a very short work area): go beside the pill.
    let y = pill.y;
    let beside_right = right(pill).saturating_add(GAP);
    let candidate = if beside_right + w <= right(work) {
        Rect { x: beside_right, y, width, height }
    } else {
        Rect { x: pill.x.saturating_sub(GAP).saturating_sub(w), y, width, height }
    };
    clamp_into(candidate, work)
}

/// The pill dropped with its top-left at `pos`, kept fully inside `work`. It stays where it was put
/// across redraws and state changes, only nudged back on screen if the display layout changed.
pub fn keep_on_screen(pill: Rect, pos: (i32, i32), work: Rect) -> Rect {
    clamp_into(Rect { x: pos.0, y: pos.1, width: pill.width, height: pill.height }, work)
}

/// Skydive parity #9: where the pill sits. A drop near the top snaps to the top-left, top-centre or top-right;
/// anywhere else it stays where it was dropped.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PillSpot {
    TopLeft,
    TopCentre,
    TopRight,
    At(i32, i32),
}

pub const SNAP_BAND: i32 = 120;
const EDGE: i32 = 18;

pub fn snap(pill: Rect, work: Rect) -> PillSpot {
    if pill.y - work.y > SNAP_BAND {
        return PillSpot::At(pill.x, pill.y);
    }
    let centre = pill.x + pill.width as i32 / 2 - work.x;
    let third = work.width as i32 / 3;
    if centre < third {
        PillSpot::TopLeft
    } else if centre > 2 * third {
        PillSpot::TopRight
    } else {
        PillSpot::TopCentre
    }
}

/// Where a dropped pill goes. The named top spots belong to the main screen (`dock`); a drop on any other
/// screen stays exactly where it was put.
pub fn drop_spot(pill: Rect, monitor: Rect, dock: Rect) -> PillSpot {
    let (cx, cy) = (pill.x + pill.width as i32 / 2, pill.y + pill.height as i32 / 2);
    match snap(pill, monitor) {
        named if contains(dock, cx, cy) => named,
        _ => PillSpot::At(pill.x, pill.y),
    }
}

/// `place` with named spots on the main screen and dropped points anywhere on the desktop.
pub fn place_spot(spot: PillSpot, pill: Rect, dock: Rect, workspace: Rect, top_offset: u32) -> Rect {
    let area = if matches!(spot, PillSpot::At(..)) { workspace } else { dock };
    place(spot, pill, area, top_offset)
}

/// Top-left corner of a pill of this size at `spot`, kept on screen.
pub fn place(spot: PillSpot, pill: Rect, work: Rect, top_offset: u32) -> Rect {
    let y = work.y + top_offset as i32;
    let pos = match spot {
        PillSpot::TopLeft => (work.x + EDGE, y),
        PillSpot::TopCentre => (work.x + (work.width as i32 - pill.width as i32) / 2, y),
        PillSpot::TopRight => (work.x + work.width as i32 - pill.width as i32 - EDGE, y),
        PillSpot::At(x, y) => (x, y),
    };
    keep_on_screen(pill, pos, work)
}

pub fn spot_text(spot: PillSpot) -> String {
    match spot {
        PillSpot::TopLeft => "top-left".into(),
        PillSpot::TopCentre => "top-centre".into(),
        PillSpot::TopRight => "top-right".into(),
        PillSpot::At(x, y) => format!("{x},{y}"),
    }
}

pub fn parse_spot(text: &str) -> Option<PillSpot> {
    match text.trim() {
        "top-left" => Some(PillSpot::TopLeft),
        "top-centre" => Some(PillSpot::TopCentre),
        "top-right" => Some(PillSpot::TopRight),
        other => {
            let (x, y) = other.split_once(',')?;
            Some(PillSpot::At(x.trim().parse().ok()?, y.trim().parse().ok()?))
        }
    }
}

/// Item under a global point, if any.
pub fn item_at(menu: Rect, x: i32, y: i32) -> Option<usize> {
    let (lx, ly) = (x - menu.x, y - menu.y);
    if lx < 0 || ly < MENU_PAD as i32 || lx >= menu.width as i32 {
        return None;
    }
    let row = (ly - MENU_PAD as i32) / ITEM_HEIGHT as i32;
    let end = MENU_PAD as i32 + ITEM_HEIGHT as i32 * ITEMS.len() as i32;
    (ly < end && (row as usize) < ITEMS.len()).then_some(row as usize)
}

pub fn contains(r: Rect, x: i32, y: i32) -> bool {
    x >= r.x && y >= r.y && x < right(r) && y < bottom(r)
}

/// Where the settings window opens: centred on the display.
pub const SETTINGS_SIZE: (u32, u32) = (520, 712);

pub fn settings_bounds(display: Rect) -> Rect {
    // The size is fixed (the picture is drawn at exactly this size); only the position adapts.
    let (w, h) = SETTINGS_SIZE;
    Rect {
        x: display.x + (display.width as i32 - w as i32).max(0) / 2,
        y: display.y + (display.height as i32 - h as i32).max(0) / 2,
        width: w,
        height: h,
    }
}

/// Everything in the settings window a person can click.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SettingsHit {
    Close,
    ToggleListen,
    Shortcut(Shortcut),
    Speed(ActionSpeed),
    Model(ModelSpeed),
    /// Follow me: true is On, false is Off.
    FollowMe(bool),
    /// The standing instructions box: click, then type.
    Instructions,
}

/// Button rectangles, local to the settings window.
pub fn settings_buttons() -> (Rect, Rect) {
    let (w, h) = SETTINGS_SIZE;
    let close = Rect { x: w as i32 - 20 - 96, y: h as i32 - 20 - 36, width: 96, height: 36 };
    let toggle = Rect { x: close.x - 12 - 172, y: close.y, width: 172, height: 36 };
    (close, toggle)
}

/// Section label rows and the controls under them, local to the settings window (x 24, 472 wide).
pub const SECTION_SHORTCUT_Y: i32 = 54;
pub const SECTION_SPEED_Y: i32 = 118;
pub const SECTION_MODEL_Y: i32 = 182;
pub const SECTION_INSTRUCTIONS_Y: i32 = 246;
pub const CHIP_HEIGHT: u32 = 30;
pub const SECTION_FOLLOW_Y: i32 = 362;
pub const NOTE_Y: i32 = 424;
pub const INFO_Y: i32 = 470;

fn chips(y: i32, n: usize) -> Vec<Rect> {
    let gap = 8;
    let width = (472 - gap * (n as i32 - 1)) / n as i32;
    (0..n as i32).map(|i| Rect { x: 24 + i * (width + gap), y, width: width as u32, height: CHIP_HEIGHT }).collect()
}

pub fn instructions_box() -> Rect {
    Rect { x: 24, y: SECTION_INSTRUCTIONS_Y + 24, width: 472, height: 84 }
}

/// Every clickable control with its rectangle, local to the settings window.
pub fn settings_controls() -> Vec<(SettingsHit, Rect)> {
    let mut out = Vec::new();
    for (s, r) in SHORTCUTS.iter().zip(chips(SECTION_SHORTCUT_Y + 24, SHORTCUTS.len())) {
        out.push((SettingsHit::Shortcut(*s), r));
    }
    for (s, r) in SPEEDS.iter().zip(chips(SECTION_SPEED_Y + 24, SPEEDS.len())) {
        out.push((SettingsHit::Speed(*s), r));
    }
    for (m, r) in [ModelSpeed::Default, ModelSpeed::Smartest].iter().zip(chips(SECTION_MODEL_Y + 24, 2)) {
        out.push((SettingsHit::Model(*m), r));
    }
    out.push((SettingsHit::Instructions, instructions_box()));
    for (on, r) in [true, false].iter().zip(chips(SECTION_FOLLOW_Y + 24, 2)) {
        out.push((SettingsHit::FollowMe(*on), r));
    }
    let (close, toggle) = settings_buttons();
    out.push((SettingsHit::Close, close));
    out.push((SettingsHit::ToggleListen, toggle));
    out
}

pub fn settings_hit(x: i32, y: i32) -> Option<SettingsHit> {
    settings_controls().into_iter().find(|(_, r)| contains(*r, x, y)).map(|(h, _)| h)
}

/// What the settings window shows besides the fixed facts: the saved choices and a plain note.
#[derive(Clone, Debug)]
pub struct SettingsView {
    pub settings: Settings,
    /// The shortcut Windows actually gave Jarvis (not the saved one when that was taken).
    pub active: Shortcut,
    pub note: Option<String>,
    /// The instructions box has the keyboard.
    pub typing: bool,
}

/// Characters that fit on one line of the instructions box.
pub const INSTRUCTION_COLUMNS: usize = 56;

/// Wrap text into lines of at most `columns` characters (breaking at spaces when it can) and keep the last
/// `keep` lines, so the end of what is being typed stays in view.
pub fn wrap_tail(text: &str, columns: usize, keep: usize) -> Vec<String> {
    let mut lines: Vec<String> = Vec::new();
    for para in text.split('\n') {
        let mut line = String::new();
        for word in para.split(' ') {
            let mut word = word.to_string();
            while word.chars().count() > columns {
                if !line.is_empty() {
                    lines.push(std::mem::take(&mut line));
                }
                lines.push(word.chars().take(columns).collect());
                word = word.chars().skip(columns).collect();
            }
            let extra = usize::from(!line.is_empty());
            if line.chars().count() + extra + word.chars().count() > columns {
                lines.push(std::mem::take(&mut line));
            }
            if !line.is_empty() {
                line.push(' ');
            }
            line.push_str(&word);
        }
        lines.push(line);
    }
    let start = lines.len().saturating_sub(keep);
    lines.split_off(start)
}

/// What the pill shows. `status` replaces the state label; `field` is the text box (voice only, never typed).
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct PillView {
    pub status: Option<String>,
    pub field: Option<(String, bool)>,
}

pub const HINT_IDLE: &str = "Press Ctrl+Space or tap to talk";

/// The pill's wording, newest first: what it just heard, a note (mic or model problem), listening,
/// then the hint. `heard` is `Some` only while the words are fresh.
pub fn pill_view(state: &PillState, voice: &VoiceView, heard: Option<&str>) -> PillView {
    pill_view_with_hint(state, voice, heard, HINT_IDLE)
}

/// The idle hint names the shortcut the person chose.
pub fn hint_for(shortcut: Shortcut) -> String {
    format!("Press {} or tap to talk", shortcut.label())
}

pub fn pill_view_with_hint(state: &PillState, voice: &VoiceView, heard: Option<&str>, hint: &str) -> PillView {
    let status = match state {
        PillState::Ready if voice.listening => Some("Listening".to_string()),
        _ => None,
    };
    let field = if let Some(text) = heard.filter(|t| !t.trim().is_empty()) {
        (format!("\u{201c}{}\u{201d}", text.trim()), true)
    } else if let Some(note) = &voice.note {
        (note.clone(), voice.listening)
    } else if voice.listening && voice.hearing {
        ("Hearing you...".into(), true)
    } else if voice.listening {
        ("Listening...".into(), true)
    } else {
        (hint.into(), false)
    };
    PillView { status, field: Some(field) }
}

/// The lines of the settings window, in order: (label, value).
pub fn settings_rows(info: &SettingsInfo, listening: bool, shortcut: Shortcut) -> Vec<(&'static str, String)> {
    vec![
        (
            "Hotkey",
            if info.hotkey_ok {
                format!("{} (works in any app)", shortcut.label())
            } else {
                format!("{} is used by another app. Tap the pill instead.", shortcut.label())
            },
        ),
        ("Listening", if listening { "On" } else { "Off" }.to_string()),
        ("Speech model", info.model.clone()),
        ("Stop listening", "say \"dismiss Jarvis\" or press Escape".to_string()),
        ("Wake Jarvis", "Ctrl+Shift+Space (starts with Windows, hidden)".to_string()),
        // 1.6.16 (Joel 20 Dec 2026: "see the version of it when I go to its settings").
        ("Version", format!("Jarvis {}", env!("CARGO_PKG_VERSION"))),
    ]
}

#[cfg(test)]
mod tests {
    use super::*;

    const WORK: Rect = Rect { x: 0, y: 0, width: 1920, height: 1040 };

    #[test]
    fn named_spots_belong_to_the_main_screen_and_other_drops_stay_put() {
        let pill = |x, y| Rect { x, y, width: 300, height: 44 };
        let desktop = Rect { x: 0, y: -360, width: 3840, height: 1440 };
        let second = Rect { x: 1920, y: -360, width: 1920, height: 1040 };
        assert_eq!(drop_spot(pill(810, 20), WORK, WORK), PillSpot::TopCentre);
        assert_eq!(drop_spot(pill(2730, -340), second, WORK), PillSpot::At(2730, -340));
        assert_eq!(place_spot(PillSpot::TopCentre, pill(0, 0), WORK, desktop, 18).y, 18);
        assert_eq!(place_spot(PillSpot::At(2730, -340), pill(0, 0), WORK, desktop, 18).y, -340);
    }

    #[test]
    fn a_drop_near_the_top_snaps_to_a_corner_or_centre_and_is_remembered_as_text() {
        let pill = |x, y| Rect { x, y, width: 300, height: 44 };
        assert_eq!(snap(pill(1700, 40), WORK), PillSpot::TopRight);
        assert_eq!(snap(pill(10, 5), WORK), PillSpot::TopLeft);
        assert_eq!(snap(pill(800, 60), WORK), PillSpot::TopCentre);
        // Planted: a drop lower down is not snapped; it stays put.
        assert_eq!(snap(pill(700, 400), WORK), PillSpot::At(700, 400));
        let right = place(PillSpot::TopRight, pill(0, 0), WORK, 18);
        assert_eq!((right.x, right.y), (1920 - 300 - 18, 18));
        // A wider pill (Paused) docked right stays fully on screen and right-aligned.
        let wide = place(PillSpot::TopRight, Rect { x: 0, y: 0, width: 672, height: 44 }, WORK, 18);
        assert_eq!(wide.x + 672, 1920 - 18);
        for spot in [PillSpot::TopLeft, PillSpot::TopCentre, PillSpot::TopRight, PillSpot::At(5, 300)] {
            assert_eq!(parse_spot(&spot_text(spot)), Some(spot));
        }
        assert_eq!(parse_spot("junk"), None);
    }

    fn pill(x: i32, y: i32) -> Rect {
        Rect { x, y, width: 360, height: 40 }
    }

    #[test]
    fn opens_below_a_top_docked_pill_and_clear_of_it() {
        let p = pill(780, 18);
        let m = place_menu(p, (900, 30), menu_size(), WORK);
        assert!(m.y >= p.y + 40 + GAP, "menu starts below the pill: {m:?}");
        assert!(!intersects(m, p));
        assert_eq!(m.x, 900, "left edge follows the click");
    }

    #[test]
    fn flips_above_when_the_pill_is_dragged_to_the_bottom() {
        let p = pill(780, 990);
        let m = place_menu(p, (800, 1000), menu_size(), WORK);
        assert!(m.y + m.height as i32 <= p.y - GAP + 0, "menu ends above the pill: {m:?}");
        assert!(!intersects(m, p));
    }

    #[test]
    fn stays_inside_the_work_area_at_every_edge() {
        for &(px, py) in &[(0, 0), (1560, 0), (0, 1000), (1560, 1000), (780, 500), (1000, 1000)] {
            for &ax in &[px, px + 359, 5, 1915] {
                let p = pill(px, py);
                let m = place_menu(p, (ax, py + 20), menu_size(), WORK);
                assert!(m.x >= WORK.x && m.y >= WORK.y, "{m:?} for pill {p:?}");
                assert!(m.x + m.width as i32 <= 1920 && m.y + m.height as i32 <= 1040, "{m:?} for pill {p:?}");
                assert!(!intersects(m, p), "{m:?} overlaps pill {p:?}");
            }
        }
    }

    #[test]
    fn respects_a_work_area_that_is_not_at_the_origin() {
        // A second monitor to the left, with the taskbar taking the bottom 48 px.
        let work = Rect { x: -1920, y: 0, width: 1920, height: 1032 };
        let p = Rect { x: -1500, y: 980, width: 360, height: 40 };
        let m = place_menu(p, (-1400, 990), menu_size(), work);
        assert!(m.y + m.height as i32 <= 1032 && m.x >= -1920);
        assert!(!intersects(m, p));
    }

    #[test]
    fn goes_beside_the_pill_when_there_is_no_vertical_room() {
        let work = Rect { x: 0, y: 0, width: 1000, height: 150 };
        let p = Rect { x: 300, y: 55, width: 360, height: 40 };
        let m = place_menu(p, (400, 70), menu_size(), work);
        assert!(!intersects(m, p), "{m:?}");
        assert!(m.x >= 0 && m.x + m.width as i32 <= 1000);
    }

    #[test]
    fn a_dragged_pill_stays_put_and_is_clamped_to_the_screen() {
        let p = pill(780, 18);
        assert_eq!(keep_on_screen(p, (100, 200), WORK), pill(100, 200));
        assert_eq!(keep_on_screen(p, (-50, -50), WORK), pill(0, 0));
        assert_eq!(keep_on_screen(p, (5000, 5000), WORK), pill(1560, 1000));
        // A wider state (Paused) at the same drop point is nudged left, not moved to the dock.
        let wide = Rect { width: 672, ..p };
        assert_eq!(keep_on_screen(wide, (1800, 100), WORK).x, 1920 - 672);
    }

    #[test]
    fn items_are_hit_by_row() {
        let m = Rect { x: 100, y: 200, width: MENU_WIDTH, height: menu_size().1 };
        assert_eq!(item_at(m, 110, 200 + MENU_PAD as i32 + 5), Some(0));
        assert_eq!(item_at(m, 110, 200 + MENU_PAD as i32 + ITEM_HEIGHT as i32 + 1), Some(1));
        assert_eq!(item_at(m, 110, 200 + MENU_PAD as i32 + 2 * ITEM_HEIGHT as i32 + 1), Some(2));
        assert_eq!(item_at(m, 110, 200 + 2), None, "top padding");
        assert_eq!(item_at(m, 99, 230), None, "left of the menu");
        assert_eq!(item_at(m, 110, 200 + menu_size().1 as i32), None, "below the menu");
    }

    #[test]
    fn settings_window_is_centred_and_its_buttons_are_inside_it() {
        let b = settings_bounds(Rect { x: 0, y: 0, width: 1920, height: 1080 });
        assert_eq!((b.x, b.y), ((1920 - SETTINGS_SIZE.0 as i32) / 2, (1080 - SETTINGS_SIZE.1 as i32) / 2));
        let (close, toggle) = settings_buttons();
        for r in [close, toggle] {
            assert!(r.x >= 0 && r.y >= 0);
            assert!(r.x + r.width as i32 <= SETTINGS_SIZE.0 as i32);
            assert!(r.y + r.height as i32 <= SETTINGS_SIZE.1 as i32);
        }
        assert!(!intersects(close, toggle));
        assert_eq!(settings_hit(close.x + 3, close.y + 3), Some(SettingsHit::Close));
        assert_eq!(settings_hit(toggle.x + 3, toggle.y + 3), Some(SettingsHit::ToggleListen));
        assert_eq!(settings_hit(5, 5), None);
    }

    #[test]
    fn pill_wording_follows_the_python_build() {
        let idle = VoiceView::default();
        let v = pill_view(&PillState::Ready, &idle, None);
        assert_eq!(v.field, Some((HINT_IDLE.to_string(), false)));
        assert_eq!(v.status, None);

        let on = VoiceView { listening: true, ..Default::default() };
        let v = pill_view(&PillState::Ready, &on, None);
        assert_eq!(v.status.as_deref(), Some("Listening"));
        assert_eq!(v.field, Some(("Listening...".to_string(), true)));

        let hearing = VoiceView { listening: true, hearing: true, note: None };
        assert_eq!(pill_view(&PillState::Ready, &hearing, None).field.unwrap().0, "Hearing you...");

        let v = pill_view(&PillState::Ready, &on, Some("open Claude Duet"));
        assert_eq!(v.field, Some(("\u{201c}open Claude Duet\u{201d}".to_string(), true)));

        let noted = VoiceView { listening: false, hearing: false, note: Some("Speech model missing".into()) };
        assert_eq!(pill_view(&PillState::Ready, &noted, None).field.unwrap().0, "Speech model missing");

        // While a task runs, the state label stays "Working"; heard words still show.
        assert_eq!(pill_view(&PillState::Running, &on, None).status, None);
    }

    #[test]
    fn settings_rows_report_hotkey_and_model_honestly() {
        let ok = SettingsInfo { hotkey_ok: true, model: "ggml-base.en.bin".into() };
        let rows = settings_rows(&ok, true, Shortcut::CtrlSpace);
        assert_eq!(rows[0].1, "Ctrl+Space (works in any app)");
        assert_eq!(rows[1].1, "On");
        let bad = SettingsInfo { hotkey_ok: false, model: "missing".into() };
        assert!(settings_rows(&bad, false, Shortcut::CtrlSpace)[0].1.contains("used by another app"));
    }

    #[test]
    fn every_settings_control_is_inside_the_window_clear_of_the_others_and_hit_by_its_own_point() {
        let all = settings_controls();
        assert_eq!(all.len(), 4 + 3 + 2 + 1 + 2 + 2);
        for (i, (hit, r)) in all.iter().enumerate() {
            assert!(r.x >= 0 && r.y >= 0 && r.x + r.width as i32 <= SETTINGS_SIZE.0 as i32 && r.y + r.height as i32 <= SETTINGS_SIZE.1 as i32, "{hit:?}");
            assert_eq!(settings_hit(r.x + 2, r.y + 2), Some(*hit));
            for (_, other) in &all[i + 1..] {
                assert!(!intersects(*r, *other), "{hit:?} overlaps another control");
            }
        }
        // Planted: the gap between two chips and the title strip are not controls.
        let (_, first) = all[0];
        assert_eq!(settings_hit(first.x + first.width as i32 + 3, first.y + 2), None);
        assert_eq!(settings_hit(100, 10), None);
    }

    #[test]
    fn long_instructions_wrap_and_keep_the_end_in_view() {
        assert_eq!(wrap_tail("Reply in British English.", 56, 3), vec!["Reply in British English."]);
        let long = "word ".repeat(40);
        let lines = wrap_tail(long.trim_end(), 20, 3);
        assert_eq!(lines.len(), 3);
        assert!(lines.iter().all(|l| l.chars().count() <= 20));
        assert!(lines[2].ends_with("word"));
        // Planted: one unbroken string longer than a line is cut, never dropped or looped on.
        assert_eq!(wrap_tail(&"x".repeat(130), 56, 5).len(), 3);
        assert_eq!(wrap_tail("", 56, 3), vec![String::new()]);
    }

    #[test]
    fn the_idle_hint_names_the_chosen_shortcut() {
        assert_eq!(hint_for(Shortcut::CtrlAltJ), "Press Ctrl+Alt+J or tap to talk");
        assert_eq!(hint_for(Shortcut::CtrlSpace), HINT_IDLE);
        let v = pill_view_with_hint(&PillState::Ready, &VoiceView::default(), None, &hint_for(Shortcut::AltSpace));
        assert_eq!(v.field.unwrap().0, "Press Alt+Space or tap to talk");
    }
}
