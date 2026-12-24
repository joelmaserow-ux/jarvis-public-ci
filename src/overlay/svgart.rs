//! Jarvis 1.6.0 (Joel 20 Dec 2026: "it should be able to understand and draw and paint anything on my screen ... change
//! colours, change shape, change angles, move items around, animate items"): Claude draws in SVG, and every drawn thing
//! is a NAMED object Jarvis keeps on screen. Edits ("make the kart red", "turn it 45 degrees", "spin the wheels") change
//! one object by name, cheaply: the SVG is rasterised once and moved, turned, scaled, tinted and faded as a picture.
//! Pure data and maths here (rasterising lives in render.rs), so every rule is tested on Linux.
//! OWNER: overlay/svgart.rs TEST: cargo test --lib svgart

use serde::{Deserialize, Serialize};

use crate::desktop::NormPoint;

/// Where the SVG's viewBox lands on the screen, as screen fractions (aspect kept, centred in the box).
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
pub struct Place {
    pub x: f64,
    pub y: f64,
    pub w: f64,
    pub h: f64,
}

impl Place {
    pub const FULL: Place = Place { x: 0.0, y: 0.0, w: 1.0, h: 1.0 };
    pub fn valid(&self) -> bool {
        [self.x, self.y, self.w, self.h].iter().all(|v| v.is_finite())
            && self.w > 0.0
            && self.h > 0.0
            && self.x >= -0.5
            && self.y >= -0.5
            && self.x + self.w <= 1.5
            && self.y + self.h <= 1.5
    }
}

/// How an object moves over time. Every one loops unless it says otherwise; all stop after MAX_ANIMATED_SECS.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case", tag = "type")]
pub enum Motion {
    /// Turns round its centre, one full turn every `secs` (negative turns the other way).
    Spin { secs: f64 },
    /// Rocks back and forth by `deg` degrees.
    Sway { deg: f64, secs: f64 },
    /// Floats up and down by `px` pixels.
    Bob { px: f64, secs: f64 },
    /// Grows and shrinks a little.
    Pulse { secs: f64 },
    /// Fades out and back in.
    Blink { secs: f64 },
    /// Fades in once.
    FadeIn { secs: f64 },
    /// Brightness and size jitter (a flame).
    Flicker,
    /// Slides by (dx, dy) screen fractions over `secs`, once or forever.
    Move { dx: f64, dy: f64, secs: f64, repeat: bool },
    /// Travels through the points (screen-fraction offsets from where it is drawn) over `secs`.
    Path { points: Vec<NormPoint>, secs: f64, repeat: bool },
    /// 1.6.56 (FIX-CLASS parts-cannot-hinge, Joel 24 Dec 2026 "The pieces don't float in the air ... It connects the pieces"):
    /// turns round a joint (`pivot`, in the drawing's own viewBox units) through the angles in `degs` over `secs`, eased
    /// so it never jerks: a door swinging open, a panel folding back, an arm unfolding from a body, while it stays joined.
    Hinge { pivot: [f64; 2], degs: Vec<f64>, secs: f64, repeat: bool },
    /// Shifts its colour to `to` and back.
    ColourShift { to: [u8; 3], secs: f64 },
    /// 1.6.9 (Joel 20 Dec 2026: "You could see the fire on the rocket before it added the booster instead of the fire
    /// coming in when the booster separates"): hidden until `at` seconds, then shown. `every` > 0 repeats the timeline.
    Appear { at: f64, #[serde(default)] every: f64 },
    /// 1.6.9: shown until `at` seconds, then hidden (a booster's flame cutting off). `every` > 0 repeats the timeline.
    Hide { at: f64, #[serde(default)] every: f64 },
}

fn cycle(age: f64, every: f64) -> f64 {
    if every > 0.0 { age % every } else { age }
}

/// One named thing on screen ("kart", "sun", "wave-1").
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct SvgObj {
    pub id: String,
    /// SVG elements (no outer <svg>), in viewBox units.
    pub body: String,
    /// Gradients and other <defs> the body refers to.
    pub defs: String,
    /// viewBox width and height.
    pub view: [f64; 2],
    pub place: Place,
    /// Offset from where it was drawn, screen fractions.
    pub dx: f64,
    pub dy: f64,
    /// Turned by this many degrees round its centre.
    pub rotate: f64,
    pub scale: f64,
    pub opacity: f64,
    /// Recoloured: shading kept, hue and colour changed to this.
    pub tint: Option<[u8; 3]>,
    pub flip: bool,
    pub motions: Vec<Motion>,
    /// 1.6.56 (FIX-CLASS parts-move-alone, FOUNDER-RULE Joel 24 Dec 2026: "parts should be able to move together and
    /// connect and do all sorts of cool things, they should also be able to work together"): the id of the part this one
    /// is joined to; it rides every move and hinge of that part (and of that part's own parent), plus its own motions.
    #[serde(default)]
    pub attach: Option<String>,
}

pub const MAX_BODY: usize = 60_000;
pub const MAX_OBJECTS: usize = 40;
/// 1.6.9 (Joel 20 Dec 2026: "My laptop got super hot from that"): every repaint is a full-screen picture 15 times a
/// second, so animations stop after 40 s (was 120 s); the drawing stays on screen, still.
pub const MAX_ANIMATED_SECS: f32 = 40.0;

impl SvgObj {
    pub fn new(id: &str, body: &str, defs: &str, view: [f64; 2], place: Place) -> Self {
        Self {
            id: clean_id(id),
            body: body.to_string(),
            defs: defs.to_string(),
            view,
            place,
            dx: 0.0,
            dy: 0.0,
            rotate: 0.0,
            scale: 1.0,
            opacity: 1.0,
            tint: None,
            flip: false,
            motions: vec![],
            attach: None,
        }
    }
    pub fn valid(&self) -> bool {
        !self.id.is_empty()
            && !self.body.trim().is_empty()
            && self.body.len() <= MAX_BODY
            && self.defs.len() <= MAX_BODY
            && self.view.iter().all(|v| v.is_finite() && *v > 0.0 && *v <= 20_000.0)
            && self.place.valid()
            && [self.dx, self.dy, self.rotate, self.scale, self.opacity].iter().all(|v| v.is_finite())
            && self.scale > 0.0
            && self.motions.iter().all(motion_valid)
    }
    /// The SVG document that is rasterised (size in pixels).
    pub fn document(&self, width: u32, height: u32) -> String {
        format!(
            r#"<svg xmlns="http://www.w3.org/2000/svg" xmlns:xlink="http://www.w3.org/1999/xlink" viewBox="0 0 {} {}" width="{width}" height="{height}" preserveAspectRatio="xMidYMid meet"><defs>{}</defs>{}</svg>"#,
            self.view[0], self.view[1], self.defs, self.body
        )
    }
}

/// The pixel box the viewBox fills inside `bounds` (the screen), aspect kept and centred in the place box, before any
/// offset, turn or scale: (x, y, width, height).
pub fn placed(obj: &SvgObj, bx: f64, by: f64, bw: f64, bh: f64) -> (f64, f64, f64, f64) {
    let (px, py, pw, ph) = (bx + obj.place.x * bw, by + obj.place.y * bh, obj.place.w * bw, obj.place.h * bh);
    let k = (pw / obj.view[0]).min(ph / obj.view[1]);
    let (w, h) = (obj.view[0] * k, obj.view[1] * k);
    (px + (pw - w) / 2.0, py + (ph - h) / 2.0, w.max(1.0), h.max(1.0))
}

/// 1.6.26: the id of the marker edit a new (non-add) draw starts with: everything drawn before is taken down.
pub const FRESH_DRAWING: &str = "__fresh_drawing__";

pub fn clean_id(id: &str) -> String {
    id.trim()
        .to_ascii_lowercase()
        .chars()
        .map(|c| if c.is_ascii_alphanumeric() { c } else { '-' })
        .collect::<String>()
        .trim_matches('-')
        .chars()
        .take(40)
        .collect()
}

/// 1.6.1 (K2, Windows round 50565631467: the rocket launched once, flew off the top and was gone before anyone looked;
/// FOUNDER-RULE Joel 19 Dec 2026: the launch keeps playing where he can see it): a move or path that travels more
/// than a third of the screen loops, so the thing never ends up off screen.
pub fn keep_on_screen(m: &mut Motion) {
    match m {
        Motion::Move { dx, dy, repeat, .. } if (dx.abs() > 0.33 || dy.abs() > 0.33) => *repeat = true,
        Motion::Path { points, repeat, .. } if points.last().is_some_and(|p| p.x.abs() > 0.33 || p.y.abs() > 0.33) => *repeat = true,
        _ => {}
    }
}

pub fn motion_valid(m: &Motion) -> bool {
    let f = |v: f64| v.is_finite();
    let secs = |v: f64| v.is_finite() && v.abs() >= 0.1 && v.abs() <= 120.0;
    match m {
        Motion::Spin { secs: s } => secs(*s),
        Motion::Sway { deg, secs: s } => f(*deg) && deg.abs() <= 180.0 && secs(*s),
        Motion::Bob { px, secs: s } => f(*px) && px.abs() <= 2000.0 && secs(*s),
        Motion::Pulse { secs: s } | Motion::Blink { secs: s } | Motion::FadeIn { secs: s } | Motion::ColourShift { secs: s, .. } => secs(*s),
        Motion::Flicker => true,
        Motion::Move { dx, dy, secs: s, .. } => f(*dx) && f(*dy) && dx.abs() <= 2.0 && dy.abs() <= 2.0 && secs(*s),
        Motion::Hinge { pivot, degs, secs: s, .. } => (2..=32).contains(&degs.len()) && degs.iter().all(|d| f(*d) && d.abs() <= 720.0) && pivot.iter().all(|v| f(*v) && v.abs() <= 20_000.0) && secs(*s),
        Motion::Path { points, secs: s, .. } => (2..=32).contains(&points.len()) && points.iter().all(|p| f(p.x) && f(p.y) && p.x.abs() <= 2.0 && p.y.abs() <= 2.0) && secs(*s),
        Motion::Appear { at, every } | Motion::Hide { at, every } => f(*at) && (0.0..=120.0).contains(at) && f(*every) && (0.0..=120.0).contains(every),
    }
}

/// How an object looks at `age` seconds: offset (screen fractions + pixels), turn, scale, opacity and colour mix.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Pose {
    pub dx: f64,
    pub dy: f64,
    pub dy_px: f64,
    pub rotate: f64,
    pub scale: f64,
    pub alpha: f64,
    /// (colour, 0..1 how much of it) for a colour shift.
    pub shift: Option<([u8; 3], f64)>,
    /// 1.6.56: degrees turned round `pivot` (viewBox units), a hinge.
    pub hinge: f64,
    pub pivot: Option<[f64; 2]>,
}

fn wave(age: f64, secs: f64) -> f64 {
    (age / secs * std::f64::consts::TAU).sin()
}

pub fn pose(obj: &SvgObj, age: f32) -> Pose {
    let age = f64::from(age.min(MAX_ANIMATED_SECS));
    let mut p = Pose { dx: obj.dx, dy: obj.dy, dy_px: 0.0, rotate: obj.rotate, scale: obj.scale, alpha: obj.opacity, shift: None, hinge: 0.0, pivot: None };
    for m in &obj.motions {
        match m {
            Motion::Spin { secs } => p.rotate += 360.0 * (age / secs).fract(),
            Motion::Sway { deg, secs } => p.rotate += deg * wave(age, *secs),
            Motion::Bob { px, secs } => p.dy_px += px * wave(age, *secs),
            Motion::Pulse { secs } => p.scale *= 1.0 + 0.1 * wave(age, *secs),
            Motion::Blink { secs } => p.alpha *= 0.55 + 0.45 * (0.5 + 0.5 * (age / secs * std::f64::consts::TAU).cos()),
            Motion::FadeIn { secs } => p.alpha *= (age / secs).clamp(0.0, 1.0),
            Motion::Flicker => {
                p.alpha *= 0.8 + 0.2 * (age * 21.0).sin().abs();
                p.scale *= 1.0 + 0.08 * (age * 15.0).sin() + 0.04 * (age * 33.0).sin();
            }
            Motion::Move { dx, dy, secs, repeat } => {
                let t = if *repeat { (age / secs).fract() } else { (age / secs).min(1.0) };
                let e = t * t * (3.0 - 2.0 * t);
                p.dx += dx * e;
                p.dy += dy * e;
            }
            Motion::Path { points, secs, repeat } => {
                let t = if *repeat { (age / secs).fract() } else { (age / secs).min(1.0) };
                let seg = (points.len() - 1) as f64;
                let pos = t * seg;
                let i = (pos.floor() as usize).min(points.len() - 2);
                let f = pos - i as f64;
                p.dx += points[i].x + (points[i + 1].x - points[i].x) * f;
                p.dy += points[i].y + (points[i + 1].y - points[i].y) * f;
            }
            Motion::Hinge { pivot, degs, secs, repeat } => {
                let t = if *repeat { (age / secs).fract() } else { (age / secs).min(1.0) };
                let seg = (degs.len() - 1) as f64;
                let pos = t * seg;
                let i = (pos.floor() as usize).min(degs.len() - 2);
                let f = pos - i as f64;
                let e = f * f * (3.0 - 2.0 * f);
                p.hinge += degs[i] + (degs[i + 1] - degs[i]) * e;
                p.pivot = Some(*pivot);
            }
            Motion::ColourShift { to, secs } => p.shift = Some((*to, 0.5 - 0.5 * (age / secs * std::f64::consts::TAU).cos())),
            Motion::Appear { at, every } => {
                if cycle(age, *every) < *at {
                    p.alpha = 0.0;
                }
            }
            Motion::Hide { at, every } => {
                if cycle(age, *every) >= *at {
                    p.alpha = 0.0;
                }
            }
        }
    }
    p
}

/// 1.6.56: the parts `obj` is joined to, nearest first (stops at a missing part, a loop, or 8 deep).
pub fn parent_chain<'a>(obj: &SvgObj, find: impl Fn(&str) -> Option<&'a SvgObj>) -> Vec<&'a SvgObj> {
    let mut out: Vec<&'a SvgObj> = vec![];
    let mut next = obj.attach.clone();
    while let Some(id) = next {
        if out.len() >= 8 || id == obj.id || out.iter().any(|p| p.id == id) {
            break;
        }
        let Some(p) = find(&id) else { break };
        next = p.attach.clone();
        out.push(p);
    }
    out
}

pub fn animating(obj: &SvgObj, age: f32) -> bool {
    if age >= MAX_ANIMATED_SECS {
        return false;
    }
    let age = f64::from(age);
    obj.motions.iter().any(|m| match m {
        Motion::FadeIn { secs } => age < *secs,
        Motion::Move { secs, repeat, .. } | Motion::Path { secs, repeat, .. } | Motion::Hinge { secs, repeat, .. } => *repeat || age < *secs,
        Motion::Appear { at, every } | Motion::Hide { at, every } => *every > 0.0 || age < *at + 0.1,
        _ => true,
    })
}

/// One change to objects already on screen, by name ("all" changes every object).
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct SvgEdit {
    pub id: String,
    /// Moved by this much (screen fractions), on top of where it is.
    pub dx: Option<f64>,
    pub dy: Option<f64>,
    /// Turned by this many more degrees.
    pub rotate: Option<f64>,
    /// Size multiplied by this.
    pub scale: Option<f64>,
    pub opacity: Option<f64>,
    pub tint: Option<[u8; 3]>,
    /// Back to its own colours.
    pub untint: bool,
    pub flip: bool,
    pub delete: bool,
    pub front: bool,
    /// New SVG elements in place of the old ones (same viewBox and place).
    pub body: Option<String>,
    /// Motions to add; `stop` removes the old ones first.
    pub motions: Vec<Motion>,
    pub stop: bool,
}

impl SvgEdit {
    pub fn valid(&self) -> bool {
        let opt = |v: Option<f64>| v.is_none_or(f64::is_finite);
        !self.id.is_empty()
            && opt(self.dx)
            && opt(self.dy)
            && opt(self.rotate)
            && opt(self.opacity)
            && self.scale.is_none_or(|s| s.is_finite() && s > 0.0 && s <= 50.0)
            && self.body.as_ref().is_none_or(|b| !b.trim().is_empty() && b.len() <= MAX_BODY)
            && self.motions.iter().all(motion_valid)
    }
    fn matches(&self, id: &str) -> bool {
        let want = clean_id(&self.id);
        want == "all" || want == id || (want.len() >= 3 && id.starts_with(&format!("{want}-")))
    }
    /// Apply to one object. False: it should be removed.
    pub fn apply(&self, obj: &mut SvgObj) -> bool {
        if self.delete {
            return false;
        }
        if let Some(v) = self.dx { obj.dx += v }
        if let Some(v) = self.dy { obj.dy += v }
        if let Some(v) = self.rotate { obj.rotate = (obj.rotate + v) % 360.0 }
        if let Some(v) = self.scale { obj.scale = (obj.scale * v).clamp(0.05, 50.0) }
        if let Some(v) = self.opacity { obj.opacity = v.clamp(0.0, 1.0) }
        if self.untint { obj.tint = None }
        if let Some(t) = self.tint { obj.tint = Some(t) }
        if self.flip { obj.flip = !obj.flip }
        if let Some(b) = &self.body { obj.body = b.clone() }
        if self.stop { obj.motions.clear() }
        obj.motions.extend(self.motions.iter().cloned());
        true
    }
}

/// Apply edits to the objects in a list of things on screen. Returns the ids an edit named but found nothing for.
pub fn apply_edits<T>(items: &mut Vec<T>, edits: &[SvgEdit], obj: impl Fn(&mut T) -> Option<&mut SvgObj>) -> Vec<String> {
    let mut missing = vec![];
    for edit in edits {
        let mut hit = false;
        let mut keep = Vec::with_capacity(items.len());
        let mut front = vec![];
        for mut item in items.drain(..) {
            match obj(&mut item) {
                Some(o) if edit.matches(&o.id) => {
                    hit = true;
                    if edit.apply(o) {
                        if edit.front { front.push(item) } else { keep.push(item) }
                    }
                }
                _ => keep.push(item),
            }
        }
        keep.extend(front);
        *items = keep;
        if !hit {
            missing.push(edit.id.clone());
        }
    }
    missing
}

/// Recolour one premultiplied RGBA pixel to `tint`, keeping its light and shade.
pub fn tint_pixel(px: [u8; 4], tint: [u8; 3], amount: f64) -> [u8; 4] {
    let a = px[3];
    if a == 0 || amount <= 0.0 {
        return px;
    }
    let un = |c: u8| f64::from(c) * 255.0 / f64::from(a);
    let (r, g, b) = (un(px[0]), un(px[1]), un(px[2]));
    let lum = (0.299 * r + 0.587 * g + 0.114 * b) / 255.0;
    // Mid-grey keeps the exact tint; darker parts darker, lighter parts toward white.
    let shade = |t: u8| {
        let t = f64::from(t);
        if lum < 0.5 { t * (lum / 0.5) * 0.85 + t * 0.15 } else { t + (255.0 - t) * ((lum - 0.5) / 0.5) * 0.7 }
    };
    let mix = |orig: f64, t: u8| (orig + (shade(t) - orig) * amount.clamp(0.0, 1.0)).clamp(0.0, 255.0);
    let pm = |c: f64| (c * f64::from(a) / 255.0).round() as u8;
    [pm(mix(r, tint[0])), pm(mix(g, tint[1])), pm(mix(b, tint[2])), a]
}

/// Mend the SVG Claude writes so one slip never loses the picture: drop a stray outer <svg>, close tags left open,
/// remove scripts and outside links.
pub fn mend(body: &str) -> String {
    let mut s = body.trim().to_string();
    // An outer <svg ...> wrapper: keep what is inside.
    if let Some(start) = s.find("<svg") {
        if let Some(open_end) = s[start..].find('>') {
            let inner_start = start + open_end + 1;
            let inner_end = s.rfind("</svg>").filter(|e| *e >= inner_start).unwrap_or(s.len());
            s = s[inner_start..inner_end].to_string();
        }
    }
    // Nothing that runs or fetches.
    for (open, close) in [("<script", "</script>"), ("<foreignObject", "</foreignObject>")] {
        while let Some(a) = s.find(open) {
            let b = s[a..].find(close).map(|e| a + e + close.len()).unwrap_or(s.len());
            s.replace_range(a..b, "");
        }
    }
    s = s.replace("href=\"http", "data-x=\"http").replace("href='http", "data-x='http");
    // Close any element left open at the end (cut-off stream).
    let mut stack: Vec<String> = vec![];
    let bytes = s.as_bytes();
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'<' {
            let end = match s[i..].find('>') {
                Some(e) => i + e,
                None => {
                    s.truncate(i);
                    break;
                }
            };
            let tag = &s[i + 1..end];
            if tag.starts_with('/') {
                let name = tag[1..].trim().to_string();
                if let Some(pos) = stack.iter().rposition(|t| *t == name) {
                    stack.truncate(pos);
                }
            } else if !tag.starts_with('!') && !tag.starts_with('?') && !tag.ends_with('/') {
                let name: String = tag.chars().take_while(|c| !c.is_whitespace()).collect();
                stack.push(name);
            }
            i = end + 1;
        } else {
            i += 1;
        }
    }
    for name in stack.iter().rev() {
        s.push_str(&format!("</{name}>"));
    }
    s
}

/// Split an SVG body into its top-level elements that carry an id, so `<g id="kart">...</g><g id="sun">...</g>` becomes
/// two objects. Elements without an id are grouped into one object called `fallback`.
pub fn split_named(body: &str, fallback: &str) -> Vec<(String, String)> {
    let s = body;
    let mut out: Vec<(String, String)> = vec![];
    let mut loose = String::new();
    let mut i = 0;
    let b = s.as_bytes();
    while i < b.len() {
        if b[i] != b'<' {
            i += 1;
            continue;
        }
        let Some(e) = s[i..].find('>').map(|e| i + e) else { break };
        let tag = &s[i + 1..e];
        if tag.starts_with('/') || tag.starts_with('!') || tag.starts_with('?') {
            i = e + 1;
            continue;
        }
        let name: String = tag.chars().take_while(|c| !c.is_whitespace() && *c != '/').collect();
        // Find the matching close for this element (counting nested same-name tags).
        let end = if tag.ends_with('/') {
            e + 1
        } else {
            let mut depth = 1;
            let mut j = e + 1;
            let mut found = s.len();
            while j < s.len() {
                let Some(k) = s[j..].find('<').map(|k| j + k) else { break };
                let Some(ke) = s[k..].find('>').map(|x| k + x) else { break };
                let t = &s[k + 1..ke];
                let tn: String = t.trim_start_matches('/').chars().take_while(|c| !c.is_whitespace() && *c != '/').collect();
                if tn == name {
                    if t.starts_with('/') {
                        depth -= 1;
                        if depth == 0 {
                            found = ke + 1;
                            break;
                        }
                    } else if !t.ends_with('/') {
                        depth += 1;
                    }
                }
                j = ke + 1;
            }
            found
        };
        let element = &s[i..end];
        let id = attr(tag, "id").map(|v| clean_id(&v)).filter(|v| !v.is_empty());
        match id {
            Some(id) if name != "defs" => out.push((id, element.to_string())),
            _ if name == "defs" => {}
            _ => loose.push_str(element),
        }
        i = end;
    }
    if !loose.trim().is_empty() {
        out.insert(0, (clean_id(fallback), loose));
    }
    // Same id twice: number them.
    let mut seen = std::collections::HashMap::<String, usize>::new();
    for (id, _) in &mut out {
        let n = seen.entry(id.clone()).or_insert(0);
        *n += 1;
        if *n > 1 {
            *id = format!("{id}-{n}");
        }
    }
    out
}

/// The <defs> blocks of a body, joined.
pub fn defs_of(body: &str) -> String {
    let mut out = String::new();
    let mut rest = body;
    while let Some(a) = rest.find("<defs") {
        let Some(open_end) = rest[a..].find('>').map(|e| a + e + 1) else { break };
        let close = rest[open_end..].find("</defs>").map(|e| open_end + e).unwrap_or(rest.len());
        out.push_str(&rest[open_end..close]);
        rest = &rest[(close + 7).min(rest.len())..];
    }
    out
}

fn attr(tag: &str, name: &str) -> Option<String> {
    for q in ['"', '\''] {
        let key = format!(" {name}={q}");
        if let Some(a) = tag.find(&key) {
            let v = &tag[a + key.len()..];
            return v.find(q).map(|e| v[..e].to_string());
        }
    }
    None
}

static SUMMARY: std::sync::Mutex<String> = std::sync::Mutex::new(String::new());

/// The owner records what is drawn after every change; the brain reads it into each new task.
/// FIX-CLASS shape-covers-words (1.6.28, Joel 21 Dec 2026 Bondi test: an animated cloud covered most of the title and
/// some words). Objects with words in them are always painted last, on top of every picture, on any drawing; the order
/// of everything else is kept. OWNER: overlay/svgart.rs TEST: cargo test --lib words_on_top_
pub fn has_words(obj: &SvgObj) -> bool {
    obj.body.contains("<text")
}

pub fn words_on_top<T>(items: &mut [T], words: impl Fn(&T) -> bool) {
    // A stable sort keeps the drawing order inside each layer.
    items.sort_by_key(|i| words(i));
}

pub fn set_summary(text: String) {
    if let Ok(mut s) = SUMMARY.lock() {
        *s = text;
    }
}

pub fn current_summary() -> String {
    SUMMARY.lock().map(|s| s.clone()).unwrap_or_default()
}

/// The one-line list of what is on screen, given to Claude each turn so it can edit by name.
pub fn summary(objs: &[&SvgObj]) -> String {
    if objs.is_empty() {
        return String::new();
    }
    let list = objs
        .iter()
        .map(|o| {
            let mut s = o.id.clone();
            if o.rotate.abs() > 0.5 { s.push_str(&format!(" turned {:.0}°", o.rotate)) }
            if (o.scale - 1.0).abs() > 0.01 { s.push_str(&format!(" x{:.2}", o.scale)) }
            if o.dx.abs() + o.dy.abs() > 0.001 { s.push_str(&format!(" moved {:+.2},{:+.2}", o.dx, o.dy)) }
            if let Some(t) = o.tint { s.push_str(&format!(" #{:02x}{:02x}{:02x}", t[0], t[1], t[2])) }
            if !o.motions.is_empty() { s.push_str(" animated") }
            if let Some(a) = &o.attach { s.push_str(&format!(" joined to {a}")) }
            s
        })
        .collect::<Vec<_>>()
        .join(", ");
    format!("Drawn on screen now (edit by name with edit_drawing): {list}")
}

#[cfg(test)]
mod tests {
    use super::*;

    fn obj(id: &str) -> SvgObj {
        SvgObj::new(id, "<circle cx='50' cy='50' r='20' fill='red'/>", "", [100.0, 100.0], Place::FULL)
    }

    #[test]
    fn hinge_turns_round_its_joint_eased_and_bad_ones_are_refused() {
        let mut o = obj("door");
        o.motions = vec![Motion::Hinge { pivot: [10.0, 50.0], degs: vec![0.0, -90.0], secs: 2.0, repeat: false }];
        assert_eq!(pose(&o, 0.0).hinge, 0.0);
        assert!((pose(&o, 1.0).hinge + 45.0).abs() < 1e-9, "eased midpoint is half way");
        assert!(pose(&o, 0.2).hinge > -9.0, "eased: starts slower than a straight line");
        assert!((pose(&o, 5.0).hinge + 90.0).abs() < 1e-9 && !animating(&o, 3.0));
        assert_eq!(pose(&o, 1.0).pivot, Some([10.0, 50.0]));
        assert!(!motion_valid(&Motion::Hinge { pivot: [0.0, 0.0], degs: vec![0.0], secs: 2.0, repeat: true }));
        assert!(!motion_valid(&Motion::Hinge { pivot: [f64::NAN, 0.0], degs: vec![0.0, 9.0], secs: 2.0, repeat: true }));
    }

    #[test]
    fn joined_parts_find_their_chain_and_never_loop() {
        let mut body = obj("body");
        let mut arm = obj("arm");
        let mut hand = obj("hand");
        arm.attach = Some("body".into());
        hand.attach = Some("arm".into());
        body.attach = Some("hand".into());
        let all = [body.clone(), arm.clone(), hand.clone()];
        let find = |id: &str| all.iter().find(|o| o.id == id);
        let chain: Vec<_> = parent_chain(&hand, find).iter().map(|o| o.id.clone()).collect();
        assert_eq!(chain, ["arm", "body"], "a loop back to itself stops");
        body.attach = None;
        assert!(parent_chain(&body, find).is_empty());
        let mut lost = obj("x");
        lost.attach = Some("gone".into());
        assert!(parent_chain(&lost, find).is_empty());
    }

    #[test]
    fn svgart_named_groups_become_separate_objects() {
        let body = r##"<defs><linearGradient id="sky"><stop offset="0" stop-color="#9cf"/></linearGradient></defs>
            <rect width="100" height="60" fill="url(#sky)"/>
            <g id="Kart"><rect x="10" y="40" width="30" height="10"/><g id="ignored-inner"><circle r="2"/></g></g>
            <g id="sun"><circle cx="80" cy="15" r="8" fill="gold"/></g><g id="sun"><circle r="1"/></g>"##;
        let parts = split_named(body, "scene");
        let ids: Vec<_> = parts.iter().map(|p| p.0.as_str()).collect();
        assert_eq!(ids, ["scene", "kart", "sun", "sun-2"]);
        assert!(parts[1].1.contains("ignored-inner"), "inner groups stay inside their parent");
        assert!(defs_of(body).contains("linearGradient"));
    }

    #[test]
    fn svgart_mend_closes_a_cut_off_stream_and_strips_scripts() {
        let m = mend("<svg viewBox='0 0 10 10'><g id='a'><circle r='2'/><script>alert(1)</script><path d='M0 0L1 1'");
        assert!(!m.contains("script") && !m.contains("<svg"));
        assert!(m.ends_with("</g>"), "{m}");
        assert!(!m.contains("<path"), "a half-written tag is dropped: {m}");
    }

    #[test]
    fn svgart_edits_change_only_the_named_object() {
        let mut items = vec![obj("kart"), obj("sun"), obj("wheel-1"), obj("wheel-2")];
        let edits = vec![
            SvgEdit { id: "kart".into(), tint: Some([0, 0, 255]), rotate: Some(45.0), ..Default::default() },
            SvgEdit { id: "wheel".into(), motions: vec![Motion::Spin { secs: 1.0 }], ..Default::default() },
            SvgEdit { id: "sun".into(), delete: true, ..Default::default() },
            SvgEdit { id: "cloud".into(), delete: true, ..Default::default() },
        ];
        let missing = apply_edits(&mut items, &edits, |o| Some(o));
        assert_eq!(missing, ["cloud"]);
        assert_eq!(items.iter().map(|o| o.id.as_str()).collect::<Vec<_>>(), ["kart", "wheel-1", "wheel-2"]);
        assert_eq!(items[0].tint, Some([0, 0, 255]));
        assert_eq!(items[0].rotate, 45.0);
        assert!(items[1].motions.len() == 1 && items[2].motions.len() == 1 && items[0].motions.is_empty());
    }

    #[test]
    fn svgart_front_moves_to_the_top() {
        let mut items = vec![obj("a"), obj("b"), obj("c")];
        apply_edits(&mut items, &[SvgEdit { id: "a".into(), front: true, ..Default::default() }], |o| Some(o));
        assert_eq!(items.last().unwrap().id, "a");
    }

    #[test]
    fn svgart_motions_pose_and_stop() {
        let mut o = obj("wheel");
        assert!(!animating(&o, 1.0));
        o.motions = vec![Motion::Spin { secs: 2.0 }];
        assert!((pose(&o, 0.5).rotate - 90.0).abs() < 1e-6);
        assert!(animating(&o, 10.0) && !animating(&o, MAX_ANIMATED_SECS));
        o.motions = vec![Motion::Move { dx: 0.2, dy: 0.0, secs: 2.0, repeat: false }];
        assert!((pose(&o, 9.0).dx - 0.2).abs() < 1e-9 && !animating(&o, 3.0));
        o.motions = vec![Motion::Path { points: vec![NormPoint { x: 0.0, y: 0.0 }, NormPoint { x: 0.4, y: 0.0 }, NormPoint { x: 0.4, y: 0.2 }], secs: 2.0, repeat: false }];
        let half = pose(&o, 1.0);
        assert!((half.dx - 0.4).abs() < 1e-9 && half.dy.abs() < 1e-9);
        assert!(!motion_valid(&Motion::Spin { secs: 0.0 }));
        // 1.6.9: a stage's flame shows only from separation, and a booster's flame cuts off, on a repeating timeline
        o.motions = vec![Motion::Appear { at: 2.0, every: 6.0 }];
        assert_eq!(pose(&o, 1.0).alpha, 0.0);
        assert!(pose(&o, 2.5).alpha > 0.0);
        assert_eq!(pose(&o, 7.0).alpha, 0.0, "the timeline repeats every 6 s");
        o.motions = vec![Motion::Hide { at: 2.0, every: 0.0 }];
        assert!(pose(&o, 1.0).alpha > 0.0);
        assert_eq!(pose(&o, 3.0).alpha, 0.0);
    }

    #[test]
    fn svgart_tint_keeps_shading() {
        let dark = tint_pixel([40, 40, 40, 255], [255, 0, 0], 1.0);
        let light = tint_pixel([220, 220, 220, 255], [255, 0, 0], 1.0);
        let mid = tint_pixel([128, 128, 128, 255], [255, 0, 0], 1.0);
        assert!(dark[0] < mid[0] || mid[0] == 255);
        assert!(light[1] > mid[1], "light parts go toward white");
        assert!(mid[0] > 200 && mid[1] < 40);
        assert_eq!(tint_pixel([0, 0, 0, 0], [255, 0, 0], 1.0), [0, 0, 0, 0]);
    }

    #[test]
    fn svgart_summary_names_every_object() {
        let mut k = obj("kart");
        k.tint = Some([255, 0, 0]);
        let s = summary(&[&k, &obj("sun")]);
        assert!(s.contains("kart") && s.contains("#ff0000") && s.contains("sun"));
    }
}

#[cfg(test)]
mod keep_tests {
    use super::*;
    #[test]
    fn svgart_a_launch_off_screen_loops_and_a_small_nudge_does_not() {
        let mut launch = Motion::Move { dx: 0.0, dy: -0.8, secs: 3.0, repeat: false };
        keep_on_screen(&mut launch);
        assert!(matches!(launch, Motion::Move { repeat: true, .. }));
        let mut nudge = Motion::Move { dx: 0.1, dy: 0.0, secs: 1.0, repeat: false };
        keep_on_screen(&mut nudge);
        assert!(matches!(nudge, Motion::Move { repeat: false, .. }));
    }

    #[test]
    fn words_on_top_keeps_text_readable_over_any_picture() {
        let mk = |id: &str, body: &str| SvgObj::new(id, body, "", [1600.0, 900.0], Place::FULL);
        let mut v = vec![mk("title", "<text>Bondi 7am</text>"), mk("sun", "<circle/>"), mk("answer", "<text x=\"1\">Yes</text>"), mk("cloud", "<path/>"), mk("dragon", "<path/>")];
        words_on_top(&mut v, has_words);
        let ids: Vec<_> = v.iter().map(|o| o.id.as_str()).collect();
        assert_eq!(ids, ["sun", "cloud", "dragon", "title", "answer"]);
    }
}
