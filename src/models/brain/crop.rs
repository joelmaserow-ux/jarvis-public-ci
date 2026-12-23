//! Jarvis 1.5.7 item 6: when only a small part of the screen changed, Claude is sent just that part (a crop) plus a
//! line saying where it sits. The points Claude then gives are fractions of the CROP; this module turns them back
//! into fractions of the whole screen before any action runs, so the control layer never knows a crop was used.

use serde_json::{Value, json};

use crate::desktop::stream::CropRect;

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct CropMap {
    pub rect: CropRect,
    pub full_w: u32,
    pub full_h: u32,
}

impl CropMap {
    /// A point given as fractions of the crop, as fractions of the whole screen.
    pub fn to_full(&self, x: f64, y: f64) -> (f64, f64) {
        let fx = (f64::from(self.rect.x) + x * f64::from(self.rect.w)) / f64::from(self.full_w.max(1));
        let fy = (f64::from(self.rect.y) + y * f64::from(self.rect.h)) / f64::from(self.full_h.max(1));
        (fx.clamp(0.0, 1.0), fy.clamp(0.0, 1.0))
    }

    /// What Claude is told next to the crop image.
    pub fn note(&self) -> String {
        let (r, w, h) = (self.rect, f64::from(self.full_w.max(1)), f64::from(self.full_h.max(1)));
        format!(
            "This picture is only a CROP of the screen, because the rest of it has not changed since your last screenshot (you still have that). \
The crop starts {} px from the left and {} px from the top of the full {}x{} screen and is {}x{} px (x {:.2} to {:.2}, y {:.2} to {:.2} of the screen). \
Give every point as a fraction of THIS CROP picture, from its top left (0,0) to its bottom right (1,1); Jarvis maps it onto the screen (except draw and edit_drawing, whose placement is always of the whole screen). \
If you need to see the whole screen, call inspect (with no target); the next picture will be the full screen.",
            r.x, r.y, self.full_w, self.full_h, r.w, r.h,
            f64::from(r.x) / w, f64::from(r.x + r.w) / w, f64::from(r.y) / h, f64::from(r.y + r.h) / h,
        )
    }
}

/// Point-like object: numeric x and y both within 0..=1 and no size (a pixel rectangle has width and height).
fn is_point(object: &serde_json::Map<String, Value>) -> Option<(f64, f64)> {
    if object.contains_key("width") || object.contains_key("height") {
        return None;
    }
    let (x, y) = (object.get("x")?.as_f64()?, object.get("y")?.as_f64()?);
    ((0.0..=1.0).contains(&x) && (0.0..=1.0).contains(&y)).then_some((x, y))
}

/// A tool call's points as screen fractions. Drawings are left alone: their x,y are offsets or whole-screen placement.
pub fn call_to_screen(map: &CropMap, tool: &str, args: &mut Value) {
    if !matches!(tool, "draw" | "edit_drawing") {
        to_screen(map, args);
    }
}

/// Rewrite every point inside a tool call's arguments from crop fractions to screen fractions.
pub fn to_screen(map: &CropMap, args: &mut Value) {
    match args {
        Value::Object(object) => {
            if let Some((x, y)) = is_point(object) {
                let (fx, fy) = map.to_full(x, y);
                object.insert("x".into(), json!(fx));
                object.insert("y".into(), json!(fy));
                return;
            }
            for value in object.values_mut() {
                to_screen(map, value);
            }
        }
        Value::Array(items) => items.iter_mut().for_each(|v| to_screen(map, v)),
        _ => {}
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn map() -> CropMap {
        CropMap { rect: CropRect { x: 960, y: 540, w: 480, h: 270 }, full_w: 1920, full_h: 1080 }
    }

    #[test]
    fn crop_points_map_back_to_the_whole_screen() {
        let m = map();
        assert_eq!(m.to_full(0.0, 0.0), (0.5, 0.5));
        assert_eq!(m.to_full(1.0, 1.0), (0.75, 0.75));
        let (x, y) = m.to_full(0.5, 0.5);
        assert!((x - 0.625).abs() < 1e-9 && (y - 0.625).abs() < 1e-9);
    }

    #[test]
    fn click_drag_and_drawing_points_are_converted_and_pixel_boxes_are_not() {
        let m = map();
        let mut click = json!({"target":{"point":{"x":0.5,"y":0.5}},"button":"left"});
        to_screen(&m, &mut click);
        assert!((click["target"]["point"]["x"].as_f64().unwrap() - 0.625).abs() < 1e-9);
        assert_eq!(click["button"], "left");
        let mut drag = json!({"from":{"point":{"x":0.0,"y":0.0}},"to":{"point":{"x":1.0,"y":1.0}}});
        to_screen(&m, &mut drag);
        assert_eq!(drag["from"]["point"]["x"].as_f64().unwrap(), 0.5);
        assert_eq!(drag["to"]["point"]["y"].as_f64().unwrap(), 0.75);
        let mut art = json!({"shapes":[{"art":{"parts":[{"shape":"polygon","points":[{"x":0.0,"y":0.0},{"x":1.0,"y":0.0},{"x":1.0,"y":1.0}]}]}}]});
        to_screen(&m, &mut art);
        assert_eq!(art["shapes"][0]["art"]["parts"][0]["points"][1]["x"].as_f64().unwrap(), 0.75);
        // Planted: a pixel box (has width and height) and numbers outside 0..1 are left alone.
        let mut boxed = json!({"bounds":{"x":0,"y":1,"width":100,"height":50}});
        to_screen(&m, &mut boxed);
        assert_eq!(boxed, json!({"bounds":{"x":0,"y":1,"width":100,"height":50}}));
        let mut pixels = json!({"at":{"x":300,"y":0.5}});
        to_screen(&m, &mut pixels);
        assert_eq!(pixels, json!({"at":{"x":300,"y":0.5}}));
        // a browser click carries x and y at the top
        let mut browser = json!({"x":0.5,"y":0.5});
        to_screen(&m, &mut browser);
        assert!((browser["x"].as_f64().unwrap() - 0.625).abs() < 1e-9);
    }

    #[test]
    fn drawings_are_not_moved_into_the_crop() {
        let m = map();
        let mut draw = json!({"place":{"x":0.0,"y":0.0,"w":0.5,"h":0.5}});
        call_to_screen(&m, "draw", &mut draw);
        assert_eq!(draw, json!({"place":{"x":0.0,"y":0.0,"w":0.5,"h":0.5}}));
        let mut click = json!({"x":0.0,"y":0.0});
        call_to_screen(&m, "click", &mut click);
        assert_eq!(click["x"].as_f64().unwrap(), 0.5);
    }

    #[test]
    fn the_note_tells_claude_where_the_crop_sits_and_how_to_aim() {
        let note = map().note();
        assert!(note.contains("CROP") && note.contains("1920x1080") && note.contains("960 px from the left") && note.contains("THIS CROP"), "{note}");
    }
}
