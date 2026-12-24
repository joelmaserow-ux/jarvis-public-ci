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
    /// 1.6.0: rasterised SVG objects (cropped to what they cover), so an animation only moves pictures.
    svg_cache: std::collections::HashMap<u64, std::rc::Rc<SvgRaster>>,
    svg_fonts: Option<std::sync::Arc<resvg::usvg::fontdb::Database>>,
    /// 1.6.13: the still shapes under the first moving one, painted once per scene (see `drawings`).
    still: Option<StillLayer>,
    /// 1.6.13: the reply box painted once per text, then only copied each animation frame.
    reply_px: Option<(Vec<String>, Rect, drawing::Style, Pixmap)>,
}

/// 1.6.13 (A2273 heat, Joel 20 Dec 2026: "make it run a little bit easier, better, and more efficiently"): what the
/// cached still layer was painted from; any change repaints it.
struct StillLayer {
    shapes: Vec<OverlayShape>,
    items: Vec<drawing::Item>,
    bounds: Rect,
    workspace: Rect,
    style: drawing::Style,
    pixmap: Pixmap,
}

/// One SVG object as pixels: cropped picture, where its top-left sits inside the placed box, and its centre.
pub(super) struct SvgRaster {
    pub pixmap: Pixmap,
    pub off: (f32, f32),
    pub centre: (f32, f32),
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
            svg_cache: std::collections::HashMap::new(),
            svg_fonts: None,
            still: None,
            reply_px: None,
        }
    }

    /// 1.6.0: an SVG object as a cropped picture at `w` x `h` pixels, tinted. Cached; None when it draws nothing.
    pub(super) fn svg_raster(&mut self, obj: &svgart::SvgObj, w: u32, h: u32, tint: Option<([u8; 3], f64)>) -> Option<std::rc::Rc<SvgRaster>> {
        let (w, h) = (w.clamp(1, 8192), h.clamp(1, 8192));
        let tint_q = tint.map(|(c, a)| (c, (a.clamp(0.0, 1.0) * 8.0).round() as u8));
        let key = {
            use std::hash::{Hash, Hasher};
            let mut hs = std::collections::hash_map::DefaultHasher::new();
            obj.body.hash(&mut hs);
            obj.defs.hash(&mut hs);
            obj.view[0].to_bits().hash(&mut hs);
            obj.view[1].to_bits().hash(&mut hs);
            obj.flip.hash(&mut hs);
            (w, h, tint_q).hash(&mut hs);
            hs.finish()
        };
        if let Some(r) = self.svg_cache.get(&key) {
            return Some(r.clone());
        }
        let t0 = std::time::Instant::now();
        let doc = obj.document(w, h);
        let mut opt = resvg::usvg::Options::default();
        if doc.contains("<text") {
            let db = self.svg_fonts.get_or_insert_with(|| {
                let mut db = resvg::usvg::fontdb::Database::new();
                db.load_system_fonts();
                db.set_sans_serif_family("Segoe UI");
                std::sync::Arc::new(db)
            });
            opt.fontdb = db.clone();
            opt.font_family = "Segoe UI".into();
        }
        let tree = match resvg::usvg::Tree::from_str(&doc, &opt) {
            Ok(t) => t,
            Err(e) => {
                crate::testhook::log_always("svg_error", format!("id={} err={e}", obj.id));
                return None;
            }
        };
        let mut full = resvg::tiny_skia::Pixmap::new(w, h)?;
        let flip = if obj.flip { resvg::tiny_skia::Transform::from_row(-1.0, 0.0, 0.0, 1.0, w as f32, 0.0) } else { resvg::tiny_skia::Transform::identity() };
        resvg::render(&tree, flip, &mut full.as_mut());
        // Crop to what is drawn.
        let data = full.data();
        let (mut x0, mut y0, mut x1, mut y1) = (w, h, 0u32, 0u32);
        for y in 0..h {
            let row = &data[(y * w * 4) as usize..((y + 1) * w * 4) as usize];
            for x in 0..w {
                if row[(x * 4 + 3) as usize] != 0 {
                    x0 = x0.min(x);
                    x1 = x1.max(x);
                    y0 = y0.min(y);
                    y1 = y1.max(y);
                }
            }
        }
        if x0 > x1 {
            crate::testhook::log_always("svg_empty", format!("id={}", obj.id));
            return None;
        }
        let (cw, ch) = (x1 - x0 + 1, y1 - y0 + 1);
        let mut out = Vec::with_capacity((cw * ch * 4) as usize);
        for y in y0..=y1 {
            let a = ((y * w + x0) * 4) as usize;
            out.extend_from_slice(&data[a..a + (cw * 4) as usize]);
        }
        if let Some((c, q)) = tint_q {
            let amount = f64::from(q) / 8.0;
            for px in out.chunks_exact_mut(4) {
                let t = svgart::tint_pixel([px[0], px[1], px[2], px[3]], c, amount);
                px.copy_from_slice(&t);
            }
        }
        let pixmap = Pixmap::from_vec(out, tiny_skia::IntSize::from_wh(cw, ch)?)?;
        let r = std::rc::Rc::new(SvgRaster { pixmap, off: (x0 as f32, y0 as f32), centre: (x0 as f32 + cw as f32 / 2.0, y0 as f32 + ch as f32 / 2.0) });
        if self.svg_cache.len() > 96 {
            self.svg_cache.clear();
        }
        self.svg_cache.insert(key, r.clone());
        crate::testhook::log_always("svg_raster", format!("id={} px={}x{} crop={}x{} ms={}", obj.id, w, h, cw, ch, t0.elapsed().as_millis()));
        Some(r)
    }

    /// 1.6.0: draw one SVG object at its pose onto the drawing layer (workspace-local pixels).
    fn draw_svg(&mut self, canvas: &mut Pixmap, obj: &svgart::SvgObj, bounds: Rect, workspace: Rect, age: f32, parents: &[(&svgart::SvgObj, f32)]) {
        let pose = svgart::pose(obj, age);
        let (bw, bh) = (f64::from(bounds.width), f64::from(bounds.height));
        let (x, y, w, h) = svgart::placed(obj, f64::from(bounds.x), f64::from(bounds.y), bw, bh);
        let tint = match (obj.tint, pose.shift) {
            (_, Some((c, a))) => Some((c, a)),
            (Some(c), None) => Some((c, 1.0)),
            (None, None) => None,
        };
        let Some(r) = self.svg_raster(obj, w.round() as u32, h.round() as u32, tint) else { return };
        let ox = (x + pose.dx * bw - f64::from(workspace.x)) as f32;
        let oy = (y + pose.dy * bh + pose.dy_px - f64::from(workspace.y)) as f32;
        let (cx, cy) = (ox + r.centre.0, oy + r.centre.1);
        let s = pose.scale as f32;
        let t = Transform::from_translate(ox + r.off.0, oy + r.off.1)
            .post_translate(-cx, -cy)
            .post_scale(s, s)
            .post_concat(Transform::from_rotate(pose.rotate as f32))
            .post_translate(cx, cy);
        // 1.6.56: a hinge turns the part round its joint (viewBox units -> pixels, moved and scaled with the part).
        let t = match pose.pivot {
            Some([vx, vy]) if pose.hinge != 0.0 => {
                let (jx, jy) = (ox as f64 + vx * w / obj.view[0], oy as f64 + vy * h / obj.view[1]);
                let (jx, jy) = (cx + s * (jx as f32 - cx), cy + s * (jy as f32 - cy));
                t.post_translate(-jx, -jy).post_concat(Transform::from_rotate(pose.hinge as f32)).post_translate(jx, jy)
            }
            _ => t,
        };
        // 1.6.56: then every part it is joined to, nearest first: that part's move from where it was drawn and its hinge.
        let mut t = t;
        for (p, page) in parents {
            t = t.post_concat(joint(p, svgart::pose(p, *page), bounds, workspace));
        }
        let paint = tiny_skia::PixmapPaint { opacity: pose.alpha.clamp(0.0, 1.0) as f32, quality: tiny_skia::FilterQuality::Bilinear, ..Default::default() };
        canvas.draw_pixmap(0, 0, r.pixmap.as_ref(), &paint, t, None);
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
        // 1.6.13 heat: an animation frame used to repaint every shape and the reply text. The shapes under the first
        // moving one and the reply box are now painted once and copied; only the moving shapes (and anything above
        // them, so the stacking order is unchanged) are painted each frame.
        let n = scene.shapes.len();
        let first_moving = scene.shapes.iter().enumerate().position(|(i, s)| s.animating(ages.get(i).copied().unwrap_or(0.0))).unwrap_or(n);
        let mut canvas = if first_moving > 0 && first_moving < n {
            let fresh = match &self.still {
                Some(l) => !(l.bounds == scene.bounds && l.workspace == workspace && l.style == style && l.shapes[..] == scene.shapes[..first_moving] && l.items[..] == items[..first_moving.min(items.len())]),
                None => true,
            };
            if fresh {
                let mut px = raster(workspace)?;
                self.draw_shapes(&mut px, scene, items, workspace, style, ages, 0..first_moving)?;
                self.still = Some(StillLayer {
                    shapes: scene.shapes[..first_moving].to_vec(),
                    items: items[..first_moving.min(items.len())].to_vec(),
                    bounds: scene.bounds,
                    workspace,
                    style,
                    pixmap: px,
                });
                crate::testhook::log_always("still_layer", format!("painted shapes={first_moving} of {n}"));
            }
            self.still.as_ref().map(|l| l.pixmap.clone()).ok_or_else(|| OverlayError::Backend("still layer".into()))?
        } else {
            self.still = None;
            raster(workspace)?
        };
        let from = if first_moving < n { first_moving } else { 0 };
        self.draw_shapes(&mut canvas, scene, items, workspace, style, ages, from..n)?;
        if let Some(reply) = items.iter().find(|i| i.kind == drawing::ItemKind::Reply) {
            let b = local(reply.bbox, workspace);
            let hit = matches!(&self.reply_px, Some((l, r, st, _)) if *l == reply.lines && *r == b && *st == style);
            if !hit {
                let mut px = raster(Rect { x: 0, y: 0, ..b })?;
                let z = Rect { x: 0, y: 0, ..b };
                if let Some(bg) = rounded(z, 12.0) {
                    fill(&mut px, &bg, Color::rgba(20, 21, 25, 215));
                }
                self.text_block(&mut px, z, &reply.lines, style, drawing::TEXT_PAD + 4, true);
                self.reply_px = Some((reply.lines.clone(), b, style, px));
            }
            if let Some((_, _, _, px)) = &self.reply_px {
                canvas.draw_pixmap(b.x, b.y, px.as_ref(), &tiny_skia::PixmapPaint::default(), Transform::identity(), None);
            }
        } else {
            self.reply_px = None;
        }
        Ok(canvas)
    }

    /// Paint shapes `range` of the scene onto `canvas` in order (workspace-local pixels).
    #[allow(clippy::too_many_arguments)]
    fn draw_shapes(
        &mut self,
        canvas: &mut Pixmap,
        scene: &Scene,
        items: &[drawing::Item],
        workspace: Rect,
        style: drawing::Style,
        ages: &[f32],
        range: std::ops::Range<usize>,
    ) -> Result<(), OverlayError> {
        let pos = |p: NormPoint| -> Result<_, OverlayError> {
            let (x, y) = p
                .to_pixel(scene.bounds)
                .map_err(|e| OverlayError::Backend(e.to_string()))?;
            Ok((
                (i64::from(x) - i64::from(workspace.x)) as f32 + 0.5,
                (i64::from(y) - i64::from(workspace.y)) as f32 + 0.5,
            ))
        };
        for (index, shape) in scene.shapes.iter().enumerate().skip(range.start).take(range.end.saturating_sub(range.start)) {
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
                        fill(canvas, &bg, DARK);
                        outline(canvas, &bg);
                        self.text(
                            canvas,
                            inset(b, 8, 0),
                            text,
                            INK,
                            (drawing::LABEL_PX, Weight::SEMIBOLD, Align::Center),
                            false,
                        );
                    }
                    continue;
                }
                OverlayShape::Point { .. } => {
                    let b = local(items[index].bbox, workspace);
                    let (cx, cy) = (b.x as f32 + b.width as f32 / 2.0, b.y as f32 + b.height as f32 / 2.0);
                    if let Some(ring) = PathBuilder::from_circle(cx, cy, 15.0) {
                        outline(canvas, &ring);
                    }
                    for (dx, dy) in [(-1.0f32, 0.0f32), (1.0, 0.0), (0.0, -1.0), (0.0, 1.0)] {
                        let mut p = PathBuilder::new();
                        p.move_to(cx + dx * 9.0, cy + dy * 9.0);
                        p.line_to(cx + dx * 20.0, cy + dy * 20.0);
                        if let Some(p) = p.finish() {
                            outline(canvas, &p);
                        }
                    }
                    if let Some(dot) = PathBuilder::from_circle(cx, cy, 4.5) {
                        stroke(canvas, &dot, Color::rgba(17, 18, 20, 210), 3.0);
                        fill(canvas, &dot, ACCENT);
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
                                        fill(canvas, &path, color);
                                    } else {
                                        stroke(canvas, &path, color, 3.0);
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
                                fill(canvas, &path, color);
                            }
                            stroke(canvas, &path, if part.filled && part.kind == art::ArtKind::Polygon { Color::rgba(17, 18, 20, (fr.alpha * 150.0) as u8) } else { color }, if part.kind == art::ArtKind::Line { 5.0 } else { 2.0 });
                        }
                    }
                    continue;
                }
                OverlayShape::Svg(obj) => {
                    let age = ages.get(index).copied().unwrap_or(0.0);
                    // 1.6.56: a joined part rides its parents' moves and hinges (FIX-CLASS parts-move-alone).
                    let find = |id: &str| {
                        scene.shapes.iter().enumerate().rev().find_map(|(i, s)| match s {
                            OverlayShape::Svg(o) if o.id == id => Some((i, o.as_ref())),
                            _ => None,
                        })
                    };
                    let chain: Vec<(&svgart::SvgObj, f32)> = svgart::parent_chain(obj, |id| find(id).map(|(_, o)| o))
                        .into_iter()
                        .map(|p| (p, find(&p.id).and_then(|(i, _)| ages.get(i).copied()).unwrap_or(age)))
                        .collect();
                    self.draw_svg(canvas, obj, scene.bounds, workspace, age, &chain);
                    continue;
                }
                OverlayShape::Edit(_) => continue,
                OverlayShape::Text { .. } => {
                    let item = &items[index];
                    self.text_block(canvas, local(item.bbox, workspace), &item.lines, style, drawing::TEXT_PAD, false);
                    continue;
                }
            }
            .ok_or_else(|| OverlayError::Backend("annotation path".into()))?;
            outline(canvas, &path);
        }
        Ok(())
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
    pub(super) fn menu(&mut self, hover: Option<usize>, listening: bool, shortcut: crate::settings::Shortcut) -> Result<Pixmap, OverlayError> {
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
                    shortcut.label(),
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

/// 1.6.56: how a part a child is joined to moves its children: its offset (screen fractions + pixels) and its hinge
/// round its joint. Turns and sizes round the part's own middle are its own, not passed on.
fn joint(p: &svgart::SvgObj, pose: svgart::Pose, bounds: Rect, workspace: Rect) -> Transform {
    let (bw, bh) = (f64::from(bounds.width), f64::from(bounds.height));
    let (mx, my) = ((pose.dx - p.dx) * bw + p.dx * bw, (pose.dy - p.dy) * bh + p.dy * bh + pose.dy_px);
    let mut t = Transform::from_translate(mx as f32, my as f32);
    if let Some([vx, vy]) = pose.pivot.filter(|_| pose.hinge != 0.0) {
        let (x, y, w, h) = svgart::placed(p, f64::from(bounds.x), f64::from(bounds.y), bw, bh);
        let jx = (x + mx + vx * w / p.view[0] - f64::from(workspace.x)) as f32;
        let jy = (y + my + vy * h / p.view[1] - f64::from(workspace.y)) as f32;
        t = t.post_translate(-jx, -jy).post_concat(Transform::from_rotate(pose.hinge as f32)).post_translate(jx, jy);
    }
    t
}

#[cfg(test)]
mod joint_tests {
    use super::*;

    #[test]
    fn a_joined_part_follows_its_parent_hinge_round_the_joint() {
        // FOUNDER-RULE Joel 24 Dec 2026: "parts should be able to move together and connect".
        let mut arm = svgart::SvgObj::new("arm", "<rect width='10' height='10'/>", "", [1000.0, 1000.0], svgart::Place::FULL);
        arm.motions = vec![svgart::Motion::Hinge { pivot: [500.0, 500.0], degs: vec![90.0, 90.0], secs: 2.0, repeat: true }];
        let b = Rect { x: 0, y: 0, width: 1000, height: 1000 };
        let t = joint(&arm, svgart::pose(&arm, 1.0), b, b);
        let mut p = [tiny_skia::Point::from_xy(600.0, 500.0)];
        t.map_points(&mut p);
        assert!((p[0].x - 500.0).abs() < 0.5 && (p[0].y - 600.0).abs() < 0.5, "a hand 100px right of the elbow swings to 100px below it: {:?}", p[0]);
        let mut still = arm.clone();
        still.motions.clear();
        let mut q = [tiny_skia::Point::from_xy(600.0, 500.0)];
        joint(&still, svgart::pose(&still, 1.0), b, b).map_points(&mut q);
        assert!((q[0].x - 600.0).abs() < 1e-3, "a parent that does not move leaves its child where it was drawn");
    }
}
