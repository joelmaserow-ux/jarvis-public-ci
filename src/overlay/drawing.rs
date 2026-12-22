//! The on-screen drawing layer, as pure geometry: where each drawing sits, which one the pointer is
//! over, where its small X goes, how the reply text is wrapped and how the text style changes.
//! Nothing here touches a window, so it is all tested on Linux. All rectangles are desktop pixels.

use serde::{Deserialize, Serialize};

use super::OverlayShape;
use crate::desktop::{NormPoint, Rect};

/// 1.6.34 (Joel 21 Dec 2026: "it typed in very small words"): text Jarvis writes on screen starts big enough to read
/// from his chair (was 22 px).
pub const DEFAULT_SIZE: u32 = 34;
pub const MIN_SIZE: u32 = 12;
pub const MAX_SIZE: u32 = 96;
/// The X chip is a square this many pixels wide.
pub const X_SIZE: u32 = 22;
/// How far outside a drawing the pointer still counts as hovering it.
pub const HOVER_MARGIN: i32 = 10;
/// Reply text wraps at this many characters per line, and is cut after this many lines.
pub const WRAP_CHARS: usize = 46;
pub const MAX_LINES: usize = 6;
/// Font size of a label chip.
pub const LABEL_PX: f32 = 28.0;

/// Colour and size of the text drawn on screen (the reply text and written text).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Style {
    pub color: [u8; 3],
    pub size: u32,
}

impl Default for Style {
    fn default() -> Self {
        Self { color: [255, 255, 255], size: DEFAULT_SIZE }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SizeChange {
    Bigger,
    Smaller,
    Px(u32),
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct StyleChange {
    pub color: Option<[u8; 3]>,
    pub size: Option<SizeChange>,
}

impl Style {
    pub fn apply(&mut self, change: &StyleChange) {
        if let Some(color) = change.color {
            self.color = color;
        }
        if let Some(size) = change.size {
            self.size = match size {
                SizeChange::Bigger => (self.size * 5).div_ceil(4),
                SizeChange::Smaller => (self.size * 4) / 5,
                SizeChange::Px(px) => px,
            }
            .clamp(MIN_SIZE, MAX_SIZE);
        }
    }
}

/// A colour word ("red", "light blue") or "#rrggbb".
pub fn colour_by_name(name: &str) -> Option<[u8; 3]> {
    let name = name.trim().to_ascii_lowercase();
    if let Some(hex) = name.strip_prefix('#')
        && hex.len() == 6
        && let Ok(v) = u32::from_str_radix(hex, 16)
    {
        return Some([(v >> 16) as u8, (v >> 8) as u8, v as u8]);
    }
    Some(match name.as_str() {
        "red" => [235, 40, 40],
        "green" => [40, 200, 80],
        "blue" => [60, 120, 255],
        "light blue" | "cyan" => [90, 210, 255],
        "yellow" => [255, 225, 40],
        "orange" => [255, 150, 30],
        "pink" => [255, 110, 190],
        "purple" => [165, 90, 240],
        "white" => [255, 255, 255],
        "black" => [10, 10, 10],
        "grey" | "gray" => [150, 150, 150],
        "gold" => [255, 200, 40],
        "brown" => [140, 90, 50],
        "silver" => [200, 205, 215],
        "teal" => [30, 170, 160],
        "navy" | "dark blue" => [25, 50, 140],
        "magenta" => [220, 50, 200],
        "lime" => [150, 230, 40],
        "violet" => [140, 90, 230],
        "dark red" | "maroon" => [140, 25, 35],
        "dark green" => [20, 110, 50],
        "beige" | "cream" => [240, 225, 190],
        "red orange" | "red-orange" => [245, 90, 30],
        "light grey" | "light gray" => [205, 205, 210],
        "dark grey" | "dark gray" => [85, 85, 90],
        _ => return None,
    })
}

/// "make the text red", "bigger text", "make the text smaller" and the like. Only whole short phrases
/// match, so an ordinary request is never taken for a restyle.
pub fn parse_style_phrase(text: &str) -> Option<StyleChange> {
    let phrase = text.to_ascii_lowercase().split_ascii_whitespace().collect::<Vec<_>>().join(" ");
    let phrase = phrase.trim_end_matches(['.', '!']);
    let phrase = phrase.strip_prefix("please ").unwrap_or(phrase);
    let size = |size| Some(StyleChange { color: None, size: Some(size) });
    let rest = match phrase {
        "bigger text" | "larger text" | "text bigger" | "text larger" => return size(SizeChange::Bigger),
        "smaller text" | "text smaller" => return size(SizeChange::Smaller),
        _ => phrase
            .strip_prefix("make the text ")
            .or_else(|| phrase.strip_prefix("make the writing "))
            .or_else(|| phrase.strip_prefix("make the words "))?,
    };
    let rest = rest.strip_prefix("a bit ").or_else(|| rest.strip_prefix("a little ")).unwrap_or(rest);
    match rest {
        "bigger" | "larger" => size(SizeChange::Bigger),
        "smaller" => size(SizeChange::Smaller),
        _ => {
            let name = rest.strip_prefix("colour ").or_else(|| rest.strip_prefix("color ")).unwrap_or(rest);
            colour_by_name(name).map(|c| StyleChange { color: Some(c), size: None })
        }
    }
}

/// "clear drawings" and its close cousins (the old "clear annotations" phrases stay too).
pub fn is_clear_phrase(phrase: &str) -> bool {
    matches!(
        phrase,
        "clear drawings"
            | "clear the drawings"
            | "clear drawing"
            | "clear all drawings"
            | "remove drawings"
            | "remove the drawings"
            | "remove all drawings"
            | "clear the screen"
    )
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ItemKind {
    /// Index into `Scene::shapes`.
    Shape(usize),
    Reply,
}

/// One drawn thing: where it is and, for text, what lines to paint.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Item {
    pub kind: ItemKind,
    /// Desktop pixels, tight around the drawing.
    pub bbox: Rect,
    /// Text lines (written text, label, reply). Empty for pure shapes.
    pub lines: Vec<String>,
}

fn clamp_i(v: i64, lo: i64, hi: i64) -> i32 {
    v.min(hi).max(lo) as i32
}

/// Wrap on spaces at `width` characters, at most `MAX_LINES` lines, the last ending in "..." when cut.
pub fn wrap(text: &str, width: usize) -> Vec<String> {
    let mut lines: Vec<String> = Vec::new();
    for paragraph in text.lines() {
        let mut line = String::new();
        for word in paragraph.split_whitespace() {
            let mut word = word.to_string();
            while word.chars().count() > width {
                let head: String = word.chars().take(width).collect();
                word = word.chars().skip(width).collect();
                if !line.is_empty() {
                    lines.push(std::mem::take(&mut line));
                }
                lines.push(head);
            }
            if !line.is_empty() && line.chars().count() + 1 + word.chars().count() > width {
                lines.push(std::mem::take(&mut line));
            }
            if !line.is_empty() {
                line.push(' ');
            }
            line.push_str(&word);
        }
        if !line.is_empty() {
            lines.push(line);
        }
    }
    if lines.len() > MAX_LINES {
        lines.truncate(MAX_LINES);
        if let Some(last) = lines.last_mut() {
            while last.chars().count() + 3 > width {
                last.pop();
            }
            last.push_str("...");
        }
    }
    lines
}

pub fn char_width(size: u32) -> u32 {
    (size * 6).div_ceil(10)
}

pub fn line_height(size: u32) -> u32 {
    (size * 13).div_ceil(10)
}

/// Size of a block of text lines at `size`, padding included.
pub fn text_block(lines: &[String], size: u32, pad: u32) -> (u32, u32) {
    let chars = lines.iter().map(|l| l.chars().count()).max().unwrap_or(0) as u32;
    (chars * char_width(size) + 2 * pad, lines.len() as u32 * line_height(size) + 2 * pad)
}

/// The chip a label sits in (desktop pixels), kept inside the workspace.
pub fn label_rect(x: i32, y: i32, text: &str, workspace: Rect) -> Rect {
    // 1.6.34: labels are drawn at LABEL_PX (was 14 px, too small to read).
    let width = (text.chars().count().min(48) as u32 * char_width(LABEL_PX as u32) + 32).min(workspace.width);
    let height = line_height(LABEL_PX as u32) + 16;
    Rect {
        x: x.min(workspace.x + (workspace.width - width) as i32),
        y: y.min(workspace.y + workspace.height.saturating_sub(height) as i32),
        width,
        height,
    }
}

fn inflate(r: Rect, by: i32) -> Rect {
    Rect {
        x: r.x - by,
        y: r.y - by,
        width: (r.width as i64 + 2 * i64::from(by)).max(1) as u32,
        height: (r.height as i64 + 2 * i64::from(by)).max(1) as u32,
    }
}

fn spanning(a: (i32, i32), b: (i32, i32), by: i32) -> Rect {
    let (x0, x1) = (a.0.min(b.0), a.0.max(b.0));
    let (y0, y1) = (a.1.min(b.1), a.1.max(b.1));
    inflate(Rect { x: x0, y: y0, width: (x1 - x0) as u32 + 1, height: (y1 - y0) as u32 + 1 }, by)
}

pub const TEXT_PAD: u32 = 6;

/// Where the reply text goes: bottom centre of the main display, above the taskbar.
pub fn reply_origin(dock: Rect, block: (u32, u32)) -> (i32, i32) {
    let x = i64::from(dock.x) + (i64::from(dock.width) - i64::from(block.0)) / 2;
    let y = i64::from(dock.y) + i64::from(dock.height) - i64::from(block.1) - 140;
    (
        clamp_i(x, i64::from(dock.x), i64::from(dock.x) + i64::from(dock.width.saturating_sub(block.0))),
        clamp_i(y, i64::from(dock.y) + 90, i64::from(dock.y) + i64::from(dock.height)),
    )
}

/// Every drawing's place. One item per shape, in order, then one for the reply text if there is one.
/// `bounds` is the reference rectangle the normalized points use.
pub fn layout(
    shapes: &[OverlayShape],
    bounds: Rect,
    workspace: Rect,
    dock: Rect,
    reply: Option<&str>,
    style: Style,
) -> Vec<Item> {
    let px = |p: &NormPoint| p.to_pixel(bounds).unwrap_or((bounds.x, bounds.y));
    let mut items = Vec::with_capacity(shapes.len() + 1);
    for (i, shape) in shapes.iter().enumerate() {
        let (bbox, lines) = match shape {
            OverlayShape::Circle { center, radius_px } => {
                let c = px(center);
                let r = radius_px.clamp(1.0, 4000.0).ceil() as i32 + 3;
                (Rect { x: c.0 - r, y: c.1 - r, width: 2 * r as u32 + 1, height: 2 * r as u32 + 1 }, vec![])
            }
            OverlayShape::Box { bounds } => (inflate(*bounds, 3), vec![]),
            OverlayShape::Arrow { from, to } => (spanning(px(from), px(to), 6), vec![]),
            OverlayShape::Point { at } => {
                let c = px(at);
                (Rect { x: c.0 - 20, y: c.1 - 20, width: 41, height: 41 }, vec![])
            }
            OverlayShape::Label { at, text } => {
                let (x, y) = px(at);
                (label_rect(x, y, text, workspace), vec![text.clone()])
            }
            OverlayShape::Art { parts } => {
                // One box round every part, at the start and the end of any slide, so one X removes the whole drawing.
                let (mut x0, mut y0, mut x1, mut y1) = (i32::MAX, i32::MAX, i32::MIN, i32::MIN);
                for part in parts {
                    let (mx, my) = match part.anim {
                        super::art::Anim::Move { dx, dy, .. } => (dx, dy),
                        _ => (0.0, 0.0),
                    };
                    let r = if part.kind == super::art::ArtKind::Disc { part.radius_px.clamp(1.0, 4000.0).ceil() as i32 + 4 } else { 6 };
                    for q in &part.points {
                        let (cx, cy) = px(q);
                        let (ex, ey) = (cx + (mx * f64::from(bounds.width)) as i32, cy + (my * f64::from(bounds.height)) as i32);
                        x0 = x0.min(cx.min(ex) - r);
                        y0 = y0.min(cy.min(ey) - r);
                        x1 = x1.max(cx.max(ex) + r);
                        y1 = y1.max(cy.max(ey) + r);
                    }
                }
                if x0 > x1 {
                    (Rect { x: bounds.x, y: bounds.y, width: 1, height: 1 }, vec![])
                } else {
                    (Rect { x: x0, y: y0, width: (x1 - x0) as u32 + 1, height: (y1 - y0) as u32 + 1 }, vec![])
                }
            }
            OverlayShape::Svg(o) => {
                // The placed box moved by its offset and grown by its scale, so the X sits on the object.
                let (x, y, w, h) = super::svgart::placed(o, f64::from(bounds.x), f64::from(bounds.y), f64::from(bounds.width), f64::from(bounds.height));
                let (x, y) = (x + o.dx * f64::from(bounds.width), y + o.dy * f64::from(bounds.height));
                let grow = o.scale.max(0.05);
                let (cx, cy) = (x + w / 2.0, y + h / 2.0);
                let (w, h) = (w * grow, h * grow);
                (Rect { x: (cx - w / 2.0) as i32, y: (cy - h / 2.0) as i32, width: w.max(1.0) as u32, height: h.max(1.0) as u32 }, vec![])
            }
            OverlayShape::Edit(_) => (Rect { x: bounds.x, y: bounds.y, width: 1, height: 1 }, vec![]),
            OverlayShape::Text { at, text } => {
                let (x, y) = px(at);
                let lines = wrap(text, WRAP_CHARS);
                let (w, h) = text_block(&lines, style.size, TEXT_PAD);
                let x = clamp_i(i64::from(x), i64::from(workspace.x), i64::from(workspace.x) + i64::from(workspace.width.saturating_sub(w)));
                let y = clamp_i(i64::from(y), i64::from(workspace.y), i64::from(workspace.y) + i64::from(workspace.height.saturating_sub(h)));
                (Rect { x, y, width: w, height: h }, lines)
            }
        };
        items.push(Item { kind: ItemKind::Shape(i), bbox, lines });
    }
    if let Some(text) = reply.filter(|t| !t.trim().is_empty()) {
        let lines = wrap(text, WRAP_CHARS);
        let (w, h) = text_block(&lines, style.size, TEXT_PAD + 4);
        let (x, y) = reply_origin(dock, (w, h));
        items.push(Item { kind: ItemKind::Reply, bbox: Rect { x, y, width: w, height: h }, lines });
    }
    items
}

/// The X chip for a drawing: centred on its top-right corner, kept on the workspace.
pub fn x_rect(bbox: Rect, workspace: Rect) -> Rect {
    let half = (X_SIZE / 2) as i64;
    let x = i64::from(bbox.x) + i64::from(bbox.width) - half;
    let y = i64::from(bbox.y) - half;
    Rect {
        x: clamp_i(x, i64::from(workspace.x), i64::from(workspace.x) + i64::from(workspace.width.saturating_sub(X_SIZE))),
        y: clamp_i(y, i64::from(workspace.y), i64::from(workspace.y) + i64::from(workspace.height.saturating_sub(X_SIZE))),
        width: X_SIZE,
        height: X_SIZE,
    }
}

pub fn contains(r: Rect, x: i32, y: i32) -> bool {
    x >= r.x && y >= r.y && i64::from(x) < i64::from(r.x) + i64::from(r.width) && i64::from(y) < i64::from(r.y) + i64::from(r.height)
}

/// Which drawing the pointer is over. A drawing already hovered stays hovered while the pointer is on
/// its X chip, so the person can reach the X. Later drawings sit on top of earlier ones.
pub fn hover_at(items: &[Item], current: Option<usize>, workspace: Rect, x: i32, y: i32) -> Option<usize> {
    if let Some(i) = current
        && let Some(item) = items.get(i)
        && contains(x_rect(item.bbox, workspace), x, y)
    {
        return Some(i);
    }
    items.iter().rposition(|item| contains(inflate(item.bbox, HOVER_MARGIN), x, y))
}

#[cfg(test)]
mod tests {
    use super::*;

    const WS: Rect = Rect { x: 0, y: 0, width: 1000, height: 800 };

    fn n(x: f64, y: f64) -> NormPoint {
        NormPoint { x, y }
    }

    fn two() -> Vec<Item> {
        layout(
            &[
                OverlayShape::Circle { center: n(0.2, 0.2), radius_px: 40.0 },
                OverlayShape::Box { bounds: Rect { x: 500, y: 400, width: 100, height: 60 } },
            ],
            WS,
            WS,
            WS,
            None,
            Style::default(),
        )
    }

    #[test]
    fn hover_finds_the_drawing_under_the_pointer_and_nothing_elsewhere() {
        let items = two();
        assert_eq!(hover_at(&items, None, WS, 200, 160), Some(0));
        assert_eq!(hover_at(&items, None, WS, 550, 430), Some(1));
        // planted negative: empty desktop is not a drawing
        assert_eq!(hover_at(&items, None, WS, 800, 700), None);
        assert_eq!(hover_at(&items, None, WS, 5, 5), None);
    }

    #[test]
    fn hover_sticks_while_the_pointer_is_on_the_x_chip() {
        let items = two();
        let x = x_rect(items[0].bbox, WS);
        let (cx, cy) = (x.x + 11, x.y + 11);
        assert_eq!(hover_at(&items, Some(0), WS, cx, cy), Some(0));
        // but only for the drawing whose chip it is
        assert_ne!(hover_at(&items, Some(1), WS, cx, cy), Some(1));
    }

    #[test]
    fn x_chip_sits_on_the_top_right_corner_and_stays_on_screen() {
        let r = Rect { x: 100, y: 100, width: 50, height: 50 };
        let x = x_rect(r, WS);
        assert_eq!((x.x, x.y), (139, 89));
        let corner = x_rect(Rect { x: 980, y: 0, width: 50, height: 50 }, WS);
        assert!(corner.x as u32 + corner.width <= WS.width && corner.y >= 0);
    }

    #[test]
    fn reply_is_an_item_after_the_shapes_and_blank_reply_is_none() {
        let with = layout(&[], WS, WS, WS, Some("Yes, I can hear you"), Style::default());
        assert_eq!(with.len(), 1);
        assert_eq!(with[0].kind, ItemKind::Reply);
        assert!(layout(&[], WS, WS, WS, Some("  "), Style::default()).is_empty());
    }

    #[test]
    fn bigger_text_makes_a_bigger_box() {
        let mut s = Style::default();
        let small = layout(&[], WS, WS, WS, Some("hello there"), s)[0].bbox;
        s.apply(&StyleChange { color: None, size: Some(SizeChange::Bigger) });
        let big = layout(&[], WS, WS, WS, Some("hello there"), s)[0].bbox;
        assert!(big.width > small.width && big.height > small.height);
    }

    #[test]
    fn style_changes_colour_and_size_within_limits() {
        let mut s = Style::default();
        s.apply(&StyleChange { color: colour_by_name("red"), size: None });
        assert_eq!(s.color, [235, 40, 40]);
        for _ in 0..30 {
            s.apply(&StyleChange { color: None, size: Some(SizeChange::Bigger) });
        }
        assert_eq!(s.size, MAX_SIZE);
        for _ in 0..30 {
            s.apply(&StyleChange { color: None, size: Some(SizeChange::Smaller) });
        }
        assert_eq!(s.size, MIN_SIZE);
        s.apply(&StyleChange { color: None, size: Some(SizeChange::Px(30)) });
        assert_eq!(s.size, 30);
        assert_eq!(colour_by_name("#10ff20"), Some([0x10, 0xff, 0x20]));
        assert_eq!(colour_by_name("not a colour"), None);
    }

    #[test]
    fn style_phrases_are_recognised_and_ordinary_requests_are_not() {
        let red = Some(StyleChange { color: Some([235, 40, 40]), size: None });
        for p in ["make the text red", "Make the text red.", "make the text red!"] {
            assert_eq!(parse_style_phrase(p), red, "{p}");
        }
        let big = Some(StyleChange { color: None, size: Some(SizeChange::Bigger) });
        for p in ["bigger text", "make the text bigger", "make the text a bit bigger", "make the text larger"] {
            assert_eq!(parse_style_phrase(p), big, "{p}");
        }
        let small = Some(StyleChange { color: None, size: Some(SizeChange::Smaller) });
        for p in ["smaller text", "make the text smaller"] {
            assert_eq!(parse_style_phrase(p), small, "{p}");
        }
        // planted negatives: these go to Claude as ordinary requests
        for p in ["make it red", "make the text file", "make a list of tasks", "open the text editor", "make the text"] {
            assert_eq!(parse_style_phrase(p), None, "{p}");
        }
    }

    #[test]
    fn clear_phrases() {
        assert!(is_clear_phrase("clear drawings"));
        assert!(!is_clear_phrase("clear my history"));
    }

    #[test]
    fn wrapping_cuts_long_text_with_dots() {
        let long = "word ".repeat(200);
        let lines = wrap(&long, 20);
        assert_eq!(lines.len(), MAX_LINES);
        assert!(lines.last().unwrap().ends_with("..."));
        assert!(lines.iter().all(|l| l.chars().count() <= 20));
        assert_eq!(wrap("short", 20), vec!["short".to_string()]);
    }
}
