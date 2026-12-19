//! Both native windows and the in-memory preview use premultiplied RGBA.

use cosmic_text::{
    Align, Attrs, Buffer, Color, Ellipsize, EllipsizeHeightLimit, FontSystem, Metrics, Shaping,
    SwashCache, Weight, Wrap,
};
use tiny_skia::{FillRule, LineCap, LineJoin, Paint, Path, PathBuilder, Pixmap, Stroke, Transform};

use super::*;
use crate::ui_copy::*;
use menu::{ITEM_HEIGHT, ITEMS, MENU_PAD};

// Colours from the Python build (src033 app/ui.py): solid dark pill, white text, red listening dot,
// green working dot, the settings window greys.
const INK: Color = Color::rgb(242, 243, 245);
const MUTED: Color = Color::rgb(155, 156, 166);
const ACCENT: Color = Color::rgb(217, 74, 92);
const GREEN: Color = Color::rgb(61, 180, 109);
const DARK: Color = Color::rgba(29, 30, 34, 255);
const RIM: Color = Color::rgba(60, 61, 68, 255);
const CHIP: Color = Color::rgb(43, 44, 49);
const WHITE: Color = Color::rgb(255, 255, 255);
const S_BG: Color = Color::rgb(21, 21, 24);
const S_CARD: Color = Color::rgb(30, 30, 35);
const S_LINE: Color = Color::rgb(52, 52, 59);
const HOVER: Color = Color::rgb(46, 46, 53);

pub struct RenderedScene {
    pub canvas: Pixmap,
    pub pill: Pixmap,
    pub layout: PillLayout,
}

pub(super) struct Renderer {
    fonts: FontSystem,
    cache: SwashCache,
    /// Voice wording for the pill. Empty for the plain upstream look.
    pub(super) view: PillView,
}

fn paint(color: Color) -> Paint<'static> {
    let mut paint = Paint::default();
    paint.set_color_rgba8(color.r(), color.g(), color.b(), color.a());
    paint
}

fn stroke(pixels: &mut Pixmap, path: &Path, color: Color, width: f32) {
    let stroke = Stroke {
        width,
        line_cap: LineCap::Round,
        line_join: LineJoin::Round,
        ..Default::default()
    };
    pixels.stroke_path(path, &paint(color), &stroke, Transform::identity(), None);
}

fn outline(canvas: &mut Pixmap, path: &Path) {
    stroke(canvas, path, Color::rgba(17, 18, 20, 210), 5.0);
    stroke(canvas, path, ACCENT, 2.5);
}

fn fill(pixels: &mut Pixmap, path: &Path, color: Color) {
    pixels.fill_path(
        path,
        &paint(color),
        FillRule::Winding,
        Transform::identity(),
        None,
    );
}

fn rounded(b: Rect, radius: f32) -> Option<Path> {
    let (x, y, w, h) = (b.x as f32, b.y as f32, b.width as f32, b.height as f32);
    if w <= 0.0 || h <= 0.0 {
        return None;
    }
    let r = radius.min(w.min(h) * 0.5);
    let mut p = PathBuilder::new();
    p.move_to(x + r, y);
    p.line_to(x + w - r, y);
    p.quad_to(x + w, y, x + w, y + r);
    p.line_to(x + w, y + h - r);
    p.quad_to(x + w, y + h, x + w - r, y + h);
    p.line_to(x + r, y + h);
    p.quad_to(x, y + h, x, y + h - r);
    p.line_to(x, y + r);
    p.quad_to(x, y, x + r, y);
    p.close();
    p.finish()
}

fn inset(b: Rect, dx: u32, dy: u32) -> Rect {
    Rect {
        x: b.x.saturating_add_unsigned(dx),
        y: b.y.saturating_add_unsigned(dy),
        width: b.width.saturating_sub(2 * dx),
        height: b.height.saturating_sub(2 * dy),
    }
}

fn raster(bounds: Rect) -> Result<Pixmap, OverlayError> {
    Pixmap::new(bounds.width, bounds.height)
        .ok_or_else(|| OverlayError::Backend(format!("pixmap {bounds:?}")))
}

/// A desktop rectangle in the drawing layer's own pixels.
fn local(b: Rect, workspace: Rect) -> Rect {
    Rect { x: b.x.saturating_sub(workspace.x), y: b.y.saturating_sub(workspace.y), ..b }
}

fn arrow(a: (f32, f32), b: (f32, f32)) -> Option<Path> {
    let (dx, dy) = (b.0 - a.0, b.1 - a.1);
    let len = dx.hypot(dy);
    if len < 1.0 {
        return PathBuilder::from_circle(a.0, a.1, 2.0);
    }
    let (ux, uy) = (dx / len, dy / len);
    let head = (0.42 * len).min(18.0);
    let mut p = PathBuilder::new();
    p.move_to(a.0, a.1);
    p.line_to(b.0, b.1);
    for side in [-0.55, 0.55] {
        p.move_to(b.0, b.1);
        p.line_to(b.0 - head * (ux + side * uy), b.1 - head * (uy - side * ux));
    }
    p.finish()
}

impl Renderer {
    pub(super) fn new() -> Self {
        Self {
            fonts: FontSystem::new(),
            cache: SwashCache::new(),
            view: PillView::default(),
        }
    }

    /// Source-over compositing into the premultiplied tiny-skia byte buffer.
    fn text(
        &mut self,
        pixels: &mut Pixmap,
        b: Rect,
        text: &str,
        color: Color,
        style: (f32, Weight, Align),
        editing: bool,
    ) -> i32 {
        if b.width == 0 || b.height == 0 || text.is_empty() {
            return 0;
        }
        let (size, weight, align) = style;
        let mut buffer = Buffer::new_empty(Metrics::new(size, b.height as f32));
        buffer.set_size(Some(b.width as f32), Some(b.height as f32));
        buffer.set_wrap(Wrap::None);
        let limit = EllipsizeHeightLimit::Lines(1);
        buffer.set_ellipsize(if editing {
            Ellipsize::Start(limit)
        } else {
            Ellipsize::End(limit)
        });
        buffer.set_text(
            text.lines().next().unwrap_or_default(),
            &Attrs::new().weight(weight),
            Shaping::Advanced,
            Some(align),
        );
        buffer.shape_until_scroll(&mut self.fonts, false);
        let width = buffer
            .layout_runs()
            .next()
            .map_or(0, |r| r.line_w.ceil() as i32);
        let (pw, ph) = (pixels.width() as i32, pixels.height() as i32);
        let dst = pixels.data_mut();
        buffer.draw(&mut self.fonts, &mut self.cache, color, |x, y, w, h, c| {
            for py in y..y + h as i32 {
                for px in x..x + w as i32 {
                    let (dx, dy) = (b.x + px, b.y + py);
                    if px < 0
                        || py < 0
                        || px >= b.width as i32
                        || py >= b.height as i32
                        || !(0..pw).contains(&dx)
                        || !(0..ph).contains(&dy)
                    {
                        continue;
                    }
                    let i = 4 * (dy as usize * pw as usize + dx as usize);
                    let alpha = u32::from(c.a());
                    for (d, s) in dst[i..i + 4].iter_mut().zip([c.r(), c.g(), c.b(), 255]) {
                        *d = ((u32::from(s) * alpha + u32::from(*d) * (255 - alpha) + 127) / 255)
                            as u8;
                    }
                }
            }
        });
        width
    }

    pub(super) fn render(
        &mut self,
        scene: &Scene,
        workspace: Rect,
        dock: Rect,
        command: &str,
        top_offset: u32,
    ) -> Result<RenderedScene, OverlayError> {
        let items = drawing::layout(&scene.shapes, scene.bounds, workspace, dock, None, drawing::Style::default());
        let canvas = self.drawings(scene, &items, workspace, drawing::Style::default(), &[])?;
        let layout = PillLayout::with_top_offset(scene, dock, top_offset);
        let pill = self.pill(&scene.pill, &layout, command)?;
        Ok(RenderedScene {
            canvas,
            pill,
            layout,
        })
    }

    /// The drawing layer: every shape, written text and the reply text, as one workspace-sized image.
    /// `items` comes from `drawing::layout` for the same scene.
    pub(super) fn drawings(
        &mut self,
        scene: &Scene,
        items: &[drawing::Item],
        workspace: Rect,
        style: drawing::Style,
        ages: &[f32],
    ) -> Result<Pixmap, OverlayError> {
        let mut canvas = raster(workspace)?;
        let pos = |p: NormPoint| -> Result<_, OverlayError> {
            let (x, y) = p
                .to_pixel(scene.bounds)
                .map_err(|e| OverlayError::Backend(e.to_string()))?;
            Ok((
                (i64::from(x) - i64::from(workspace.x)) as f32 + 0.5,
                (i64::from(y) - i64::from(workspace.y)) as f32 + 0.5,
            ))
        };
        for (index, shape) in scene.shapes.iter().enumerate() {
            let path = match shape {
                OverlayShape::Circle { center, radius_px } => {
                    let (x, y) = pos(*center)?;
                    if !radius_px.is_finite() || *radius_px <= 0.0 {
                        return Err(OverlayError::Backend(format!("radius_px {radius_px}")));
                    }
                    PathBuilder::from_circle(x, y, *radius_px as f32)
                }
                OverlayShape::Box { bounds } => rounded(
                    Rect {
                        x: bounds.x.saturating_sub(workspace.x),
                        y: bounds.y.saturating_sub(workspace.y),
                        ..*bounds
                    },
                    6.0,
                ),
                OverlayShape::Arrow { from, to } => arrow(pos(*from)?, pos(*to)?),
                OverlayShape::Label { text, .. } => {
                    let b = local(items[index].bbox, workspace);
                    if let Some(bg) = rounded(b, 8.0) {
                        fill(&mut canvas, &bg, DARK);
                        outline(&mut canvas, &bg);
                        self.text(
                            &mut canvas,
                            inset(b, 8, 0),
                            text,
                            INK,
                            (14.0, Weight::SEMIBOLD, Align::Center),
                            false,
                        );
                    }
                    continue;
                }
                OverlayShape::Point { .. } => {
                    let b = local(items[index].bbox, workspace);
                    let (cx, cy) = (b.x as f32 + b.width as f32 / 2.0, b.y as f32 + b.height as f32 / 2.0);
                    if let Some(ring) = PathBuilder::from_circle(cx, cy, 15.0) {
                        outline(&mut canvas, &ring);
                    }
                    for (dx, dy) in [(-1.0f32, 0.0f32), (1.0, 0.0), (0.0, -1.0), (0.0, 1.0)] {
                        let mut p = PathBuilder::new();
                        p.move_to(cx + dx * 9.0, cy + dy * 9.0);
                        p.line_to(cx + dx * 20.0, cy + dy * 20.0);
                        if let Some(p) = p.finish() {
                            outline(&mut canvas, &p);
                        }
                    }
                    if let Some(dot) = PathBuilder::from_circle(cx, cy, 4.5) {
                        stroke(&mut canvas, &dot, Color::rgba(17, 18, 20, 210), 3.0);
                        fill(&mut canvas, &dot, ACCENT);
                    }
                    continue;
                }
                OverlayShape::Art { parts } => {
                    let age = ages.get(index).copied().unwrap_or(0.0);
                    for part in parts {
                        let fr = art::frame(part, age);
                        let (dx, dy) = ((fr.dx * f64::from(scene.bounds.width)) as f32, (fr.dy * f64::from(scene.bounds.height)) as f32);
                        let mut pts = Vec::with_capacity(part.points.len());
                        for q in &part.points {
                            let (x, y) = pos(*q)?;
                            pts.push((x + dx, y + dy));
                        }
                        // Scale about the centre: a flame grows and shrinks, a disc pulses.
                        let (cx, cy) = (pts.iter().map(|p| p.0).sum::<f32>() / pts.len() as f32, pts.iter().map(|p| p.1).sum::<f32>() / pts.len() as f32);
                        let color = Color::rgba(part.color[0], part.color[1], part.color[2], (fr.alpha * 255.0) as u8);
                        let mut b = PathBuilder::new();
                        match part.kind {
                            art::ArtKind::Disc => {
                                let r = (part.radius_px as f32 * fr.scale).max(1.0);
                                if let Some(path) = PathBuilder::from_circle(cx, cy, r) {
                                    if part.filled {
                                        fill(&mut canvas, &path, color);
                                    } else {
                                        stroke(&mut canvas, &path, color, 3.0);
                                    }
                                }
                                continue;
                            }
                            art::ArtKind::Polygon | art::ArtKind::Line => {
                                for (i, (x, y)) in pts.iter().enumerate() {
                                    let (x, y) = (cx + (x - cx) * fr.scale.sqrt(), cy + (y - cy) * fr.scale);
                                    if i == 0 { b.move_to(x, y) } else { b.line_to(x, y) }
                                }
                                if part.kind == art::ArtKind::Polygon {
                                    b.close();
                                }
                            }
                        }
                        if let Some(path) = b.finish() {
                            if part.filled && part.kind == art::ArtKind::Polygon {
                                fill(&mut canvas, &path, color);
                            }
                            stroke(&mut canvas, &path, if part.filled && part.kind == art::ArtKind::Polygon { Color::rgba(17, 18, 20, (fr.alpha * 150.0) as u8) } else { color }, if part.kind == art::ArtKind::Line { 5.0 } else { 2.0 });
                        }
                    }
                    continue;
                }
                OverlayShape::Text { .. } => {
                    let item = &items[index];
                    self.text_block(&mut canvas, local(item.bbox, workspace), &item.lines, style, drawing::TEXT_PAD, false);
                    continue;
                }
            }
            .ok_or_else(|| OverlayError::Backend("annotation path".into()))?;
            outline(&mut canvas, &path);
        }
        if let Some(reply) = items.iter().find(|i| i.kind == drawing::ItemKind::Reply) {
            let b = local(reply.bbox, workspace);
            if let Some(bg) = rounded(b, 12.0) {
                fill(&mut canvas, &bg, Color::rgba(20, 21, 25, 215));
            }
            self.text_block(&mut canvas, b, &reply.lines, style, drawing::TEXT_PAD + 4, true);
        }
        Ok(canvas)
    }

    /// Lines of text in `b` with a dark halo so they read on any background.
    fn text_block(&mut self, canvas: &mut Pixmap, b: Rect, lines: &[String], style: drawing::Style, pad: u32, boxed: bool) {
        let lh = drawing::line_height(style.size);
        let width = b.width.saturating_sub(2 * pad) + 2 * pad;
        let color = Color::rgb(style.color[0], style.color[1], style.color[2]);
        let halo = Color::rgba(10, 10, 12, 235);
        for (n, line) in lines.iter().enumerate() {
            let row = Rect { x: b.x + pad as i32, y: b.y + pad as i32 + (n as u32 * lh) as i32, width, height: lh };
            if !boxed {
                for (dx, dy) in [(-1, 0), (1, 0), (0, -1), (0, 1), (-1, -1), (1, 1), (-1, 1), (1, -1)] {
                    let o = Rect { x: row.x + dx, y: row.y + dy, ..row };
                    self.text(canvas, o, line, halo, (style.size as f32, Weight::SEMIBOLD, Align::Left), false);
                }
            }
            self.text(canvas, row, line, color, (style.size as f32, Weight::SEMIBOLD, Align::Left), false);
        }
    }

    /// The small X that shows when the pointer is over a drawing.
    pub(super) fn x_chip(&mut self) -> Result<Pixmap, OverlayError> {
        let mut p = raster(Rect { x: 0, y: 0, width: drawing::X_SIZE, height: drawing::X_SIZE })?;
        let c = drawing::X_SIZE as f32 / 2.0;
        if let Some(disc) = PathBuilder::from_circle(c, c, c - 1.0) {
            fill(&mut p, &disc, DARK);
            stroke(&mut p, &disc, WHITE, 1.25);
        }
        let mut cross = PathBuilder::new();
        for (a, b) in [((-4.0f32, -4.0f32), (4.0f32, 4.0f32)), ((-4.0, 4.0), (4.0, -4.0))] {
            cross.move_to(c + a.0, c + a.1);
            cross.line_to(c + b.0, c + b.1);
        }
        if let Some(path) = cross.finish() {
            stroke(&mut p, &path, WHITE, 2.0);
        }
        Ok(p)
    }

    pub(super) fn pill(
        &mut self,
        state: &PillState,
        layout: &PillLayout,
        command: &str,
    ) -> Result<Pixmap, OverlayError> {
        let mut p = raster(layout.bounds)?;
        let b = Rect {
            x: 0,
            y: 0,
            ..layout.bounds
        };
        if let Some(bg) = rounded(inset(b, 1, 1), (b.height as f32 / 2.0 - 1.0).min(23.0)) {
            fill(&mut p, &bg, DARK);
            stroke(&mut p, &bg, RIM, 1.25);
        }
        let orb = match state {
            PillState::Running => GREEN,
            PillState::Listening | PillState::Editing => ACCENT,
            PillState::Reviewing(_) | PillState::Paused => Color::rgb(229, 154, 43),
            PillState::Ready if self.view.status.is_some() => ACCENT,
            PillState::Ready => INK,
            PillState::Terminated => Color::rgb(113, 117, 126),
        };
        let (cx, cy) = (24.0, layout.orb.y as f32 + 18.0);
        for (radius, color) in [
            (11.0, Color::rgba(orb.r(), orb.g(), orb.b(), 45)),
            (6.0, orb),
        ] {
            fill(
                &mut p,
                &PathBuilder::from_circle(cx, cy, radius).unwrap(),
                color,
            );
        }
        let status = layout.status;
        if let PillState::Reviewing(prompt) = state {
            let row = Rect {
                y: 14,
                height: 22,
                ..status
            };
            let timer = state.countdown(Instant::now()).unwrap();
            self.text(
                &mut p,
                Rect {
                    width: row.width.min(134),
                    ..row
                },
                state.status(),
                INK,
                (14.0, Weight::BOLD, Align::Left),
                false,
            );
            self.text(
                &mut p,
                Rect {
                    x: row.x + 134,
                    width: row.width.saturating_sub(134),
                    ..row
                },
                &timer,
                orb,
                (13.0, Weight::MEDIUM, Align::Left),
                false,
            );
            self.text(
                &mut p,
                Rect { y: 39, ..row },
                &prompt.summary,
                MUTED,
                (14.0, Weight::NORMAL, Align::Left),
                false,
            );
        } else {
            let label = self.view.status.clone();
            self.text(
                &mut p,
                status,
                label.as_deref().unwrap_or(state.status()),
                INK,
                (14.0, Weight::SEMIBOLD, Align::Left),
                false,
            );
        }
        if let Some(input) = layout.editor
            && let Some(bg) = rounded(input, (input.height as f32 / 2.0).min(12.0))
        {
            let editing = *state == PillState::Editing;
            fill(&mut p, &bg, CHIP);
            if editing {
                stroke(&mut p, &bg, ACCENT, 1.5);
            }
            let voice_field = self.view.field.clone();
            let (text, color) = if let Some((text, bright)) = voice_field.as_ref() {
                (text.as_str(), if *bright { INK } else { MUTED })
            } else if command.is_empty() && !editing && input.width < 228 {
                (STATUS_EDITING, MUTED)
            } else if command.is_empty() && !editing {
                (PLACEHOLDER_INPUT, MUTED)
            } else {
                (command, INK)
            };
            let area = inset(input, 11, 0);
            let width = self.text(
                &mut p,
                area,
                text,
                color,
                (13.0, Weight::NORMAL, Align::Left),
                editing,
            );
            if editing && area.width > 0 {
                let x = area.x + width.min(area.width as i32);
                if let Some(cursor) =
                    tiny_skia::Rect::from_xywh(x as f32, area.y as f32 + 8.0, 1.5, 20.0)
                {
                    p.fill_rect(cursor, &paint(ACCENT), Transform::identity(), None);
                }
            }
        }
        for (rect, label, background, foreground) in [
            (layout.stop, BTN_STOP, ACCENT, WHITE),
            (layout.resume, BTN_RESUME, ACCENT, WHITE),
            (layout.confirm, BTN_CONFIRM, INK, Color::rgb(20, 21, 24)),
            (layout.cancel, BTN_CANCEL, S_CARD, INK),
        ] {
            if let Some(rect) = rect
                && let Some(bg) = rounded(rect, 12.0)
            {
                fill(&mut p, &bg, background);
                self.text(
                    &mut p,
                    rect,
                    label,
                    foreground,
                    (14.0, Weight::BOLD, Align::Center),
                    false,
                );
            }
        }
        Ok(p)
    }

    /// The dark right-click menu. `hover` is the highlighted row.
    pub(super) fn menu(&mut self, hover: Option<usize>, listening: bool) -> Result<Pixmap, OverlayError> {
        let (w, h) = menu::menu_size();
        let mut p = raster(Rect { x: 0, y: 0, width: w, height: h })?;
        let b = Rect { x: 0, y: 0, width: w, height: h };
        if let Some(bg) = rounded(inset(b, 1, 1), 12.0) {
            fill(&mut p, &bg, DARK);
            stroke(&mut p, &bg, RIM, 1.25);
        }
        for (i, (item, label)) in ITEMS.iter().enumerate() {
            let row = Rect {
                x: 6,
                y: (MENU_PAD + ITEM_HEIGHT * i as u32) as i32,
                width: w - 12,
                height: ITEM_HEIGHT,
            };
            if hover == Some(i)
                && let Some(bg) = rounded(row, 8.0)
            {
                fill(&mut p, &bg, HOVER);
            }
            let text = match item {
                menu::MenuItem::ToggleListen if listening => "Pause listening",
                menu::MenuItem::ToggleListen => "Start listening",
                menu::MenuItem::FollowMe if crate::settings::follow_me() => crate::ui_copy::FOLLOW_ME_MENU_ON,
                menu::MenuItem::FollowMe => crate::ui_copy::FOLLOW_ME_MENU_OFF,
                _ => label,
            };
            self.text(&mut p, inset(row, 12, 0), text, INK, (14.0, Weight::NORMAL, Align::Left), false);
            if matches!(item, menu::MenuItem::ToggleListen) {
                self.text(
                    &mut p,
                    inset(row, 12, 0),
                    crate::settings::load().shortcut().label(),
                    MUTED,
                    (12.0, Weight::NORMAL, Align::Right),
                    false,
                );
            }
        }
        Ok(p)
    }

    /// The dark settings window with its controls (drawn in settings_panel.rs).
    pub(super) fn settings(
        &mut self,
        info: &SettingsInfo,
        listening: bool,
        log: &[String],
        view: &menu::SettingsView,
    ) -> Result<Pixmap, OverlayError> {
        self.settings_panel(info, listening, log, view)
    }
}

mod settings_panel;
