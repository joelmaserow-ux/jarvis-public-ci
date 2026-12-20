//! The dark settings window with real controls (Skydive parity #10): shortcut, action speed, model speed,
//! standing instructions, then the facts and the last things heard. Layout and hit testing live in menu.rs.
use super::*;

const SEL: Color = Color::rgb(217, 74, 92);

impl Renderer {
    pub(super) fn settings_panel(
        &mut self,
        info: &SettingsInfo,
        listening: bool,
        log: &[String],
        view: &menu::SettingsView,
    ) -> Result<Pixmap, OverlayError> {
        let (w, h) = menu::SETTINGS_SIZE;
        let full = Rect { x: 0, y: 0, width: w, height: h };
        let mut p = raster(full)?;
        if let Some(bg) = rounded(full, 14.0) {
            fill(&mut p, &bg, S_BG);
            stroke(&mut p, &bg, S_LINE, 1.5);
        }
        let label = |this: &mut Self, p: &mut Pixmap, y: i32, text: &str| {
            this.text(p, Rect { x: 24, y, width: w - 48, height: 22 }, text, MUTED, (13.0, Weight::SEMIBOLD, Align::Left), false);
        };
        self.text(&mut p, Rect { x: 24, y: 14, width: w - 48, height: 30 }, "Jarvis settings", INK, (17.0, Weight::BOLD, Align::Left), false);
        label(self, &mut p, menu::SECTION_SHORTCUT_Y, "Open Jarvis with this shortcut");
        label(self, &mut p, menu::SECTION_SPEED_Y, "How fast Jarvis moves and types");
        label(self, &mut p, menu::SECTION_MODEL_Y, "Model speed");
        label(self, &mut p, menu::SECTION_INSTRUCTIONS_Y, "Your instructions (sent with every task)");
        label(self, &mut p, menu::SECTION_FOLLOW_Y, crate::ui_copy::FOLLOW_ME_LABEL);
        let s = &view.settings;
        for (hit, rect) in menu::settings_controls() {
            let (text, selected) = match hit {
                menu::SettingsHit::Shortcut(sc) => (sc.label(), s.shortcut() == sc),
                menu::SettingsHit::Speed(sp) => (sp.label(), s.action_speed() == sp),
                menu::SettingsHit::Model(m) => (m.label(), s.model_speed() == m),
                menu::SettingsHit::FollowMe(on) => (
                    if on { crate::ui_copy::FOLLOW_ME_ON } else { crate::ui_copy::FOLLOW_ME_OFF },
                    s.follow_me() == on,
                ),
                _ => continue,
            };
            if let Some(path) = rounded(rect, 10.0) {
                fill(&mut p, &path, if selected { SEL } else { S_CARD });
                self.text(&mut p, rect, text, if selected { WHITE } else { INK }, (13.0, Weight::SEMIBOLD, Align::Center), false);
            }
        }
        // Instructions box.
        let boxr = menu::instructions_box();
        if let Some(path) = rounded(boxr, 10.0) {
            fill(&mut p, &path, S_CARD);
            if view.typing {
                stroke(&mut p, &path, SEL, 1.5);
            }
        }
        let typed = s.instructions.clone().unwrap_or_default();
        if typed.is_empty() && !view.typing {
            self.text(&mut p, inset(boxr, 12, 8), "Click here and type, for example: always reply in British English.", MUTED, (13.0, Weight::NORMAL, Align::Left), false);
        } else {
            let lines = menu::wrap_tail(&typed, menu::INSTRUCTION_COLUMNS, 3);
            let mut last = (0, 0);
            for (i, line) in lines.iter().enumerate() {
                let row = Rect { x: boxr.x + 12, y: boxr.y + 8 + 24 * i as i32, width: boxr.width - 24, height: 24 };
                let width = self.text(&mut p, row, line, INK, (13.0, Weight::NORMAL, Align::Left), false);
                last = (row.x + width.min(row.width as i32), row.y);
            }
            if view.typing {
                let (x, y) = if lines.is_empty() { (boxr.x + 12, boxr.y + 8) } else { last };
                if let Some(c) = tiny_skia::Rect::from_xywh(x as f32 + 1.0, y as f32 + 3.0, 1.5, 18.0) {
                    p.fill_rect(c, &paint(SEL), Transform::identity(), None);
                }
            }
        }
        if let Some(note) = &view.note {
            for (i, line) in menu::wrap_tail(note, 62, 2).iter().enumerate() {
                self.text(&mut p, Rect { x: 24, y: menu::NOTE_Y + 20 * i as i32, width: w - 48, height: 20 }, line, SEL, (12.0, Weight::NORMAL, Align::Left), false);
            }
        }
        // The facts (the hotkey line moves into the note when Windows refuses it).
        let rows = menu::settings_rows(info, listening, s.shortcut());
        let facts: Vec<_> = rows.iter().skip(1).collect();
        if let Some(card) = rounded(Rect { x: 20, y: menu::INFO_Y, width: w - 40, height: 26 * facts.len() as u32 + 16 }, 10.0) {
            fill(&mut p, &card, S_CARD);
        }
        for (i, (name, value)) in facts.iter().enumerate() {
            let y = menu::INFO_Y + 8 + 26 * i as i32;
            self.text(&mut p, Rect { x: 34, y, width: 116, height: 26 }, name, MUTED, (13.0, Weight::NORMAL, Align::Left), false);
            self.text(&mut p, Rect { x: 150, y, width: w - 180, height: 26 }, value, INK, (13.0, Weight::NORMAL, Align::Left), false);
        }
        let log_top = menu::INFO_Y + 26 * facts.len() as i32 + 28;
        label(self, &mut p, log_top, "Recently heard");
        let start = log.len().saturating_sub(2);
        if log.is_empty() {
            self.text(&mut p, Rect { x: 24, y: log_top + 24, width: w - 48, height: 22 }, "Nothing yet", MUTED, (13.0, Weight::NORMAL, Align::Left), false);
        }
        for (i, line) in log[start..].iter().enumerate() {
            self.text(&mut p, Rect { x: 24, y: log_top + 24 + 22 * i as i32, width: w - 48, height: 22 }, line, INK, (13.0, Weight::NORMAL, Align::Left), false);
        }
        let (close, toggle) = menu::settings_buttons();
        for (rect, text, bg, fg) in [
            (toggle, if listening { "Pause listening" } else { "Start listening" }, S_CARD, INK),
            (close, "Close", INK, S_BG),
        ] {
            if let Some(path) = rounded(rect, 12.0) {
                fill(&mut p, &path, bg);
                self.text(&mut p, rect, text, fg, (14.0, Weight::BOLD, Align::Center), false);
            }
        }
        Ok(p)
    }
}
