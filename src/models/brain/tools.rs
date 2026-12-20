//! Only complete function calls become control updates. No partial text or
//! provider-supplied sequence number can execute a desktop action.
use std::time::Duration;

use serde::Deserialize;
use serde_json::{Value, json};

use super::{BrainEvent, Ctx, ModelError};
use crate::{
    control::{Action, Envelope, Update},
    desktop::{MouseButton, NormPoint, Rect},
    models::Target,
    overlay::OverlayShape,
};

pub(super) fn declarations() -> Vec<Value> {
    let coordinate = json!({"type":"number", "minimum":0, "maximum":1});
    let point = json!({
        "type":"object",
        "description":"Fraction of the screen from top left (0,0) to bottom right (1,1). Use [0,1] on each axis, never pixels or [0,1000].",
        "properties":{"x":coordinate,"y":coordinate},"required":["x","y"]
    });
    let string = json!({"type":"string"});
    let target = json!({
        "type":"object",
        "description":r#"Choose exactly one. Prefer {"point":{"x":0.75,"y":0.2}} for visible controls. Use {"query":"button label"} only with a grounding model."#,
        "properties":{"query":string,"point":point}
    });
    let signed = json!({"type":"integer","minimum":i32::MIN,"maximum":i32::MAX});
    let size = json!({"type":"integer","minimum":1,"maximum":u32::MAX});
    let rect = json!({
        "type":"object",
        "properties":{
            "x":signed, "y":signed, "width":size, "height":size
        },
        "required":["x","y","width","height"]
    });
    let function = |name: &str, description: &str, properties: Value, required: &[&str]| {
        json!({"name":name,"description":description,"parameters":{
            "type":"object","properties":properties,"required":required
        }})
    };
    let drawing = |description: &str| {
        format!(
            "{description} Use at most one drawing tool call per turn. Use annotate for up to 16 shapes in one update."
        )
    };
    let mut list = vec![
        function(
            "move",
            "Move the pointer to a target.",
            json!({"target":target}),
            &["target"],
        ),
        function(
            "click",
            "Click a target. Defaults to one left click. Use it only when no keyboard shortcut or known command does the job.",
            json!({"target":target,
            "button":{"type":"string","enum":["left","middle","right"]},"count":{"type":"integer","minimum":1,"maximum":u8::MAX}}),
            &["target"],
        ),
        function(
            "drag",
            "Drag from one target to another.",
            json!({"from":target,"to":target}),
            &["from", "to"],
        ),
        function(
            "scroll",
            "Scroll at a target by mouse-wheel notches (one notch is about 100 pixels; 3 to 10 is usual, at most 25). Positive delta scrolls up, negative delta scrolls down. For a long page jump use key End, PageDown or Ctrl+F instead.",
            json!({"target":target,"delta":signed}),
            &["target", "delta"],
        ),
        function(
            "key",
            r#"Press a key chord. Supply separate key names, e.g. ["Ctrl","L"]. Keyboard shortcuts come first, before any mouse hunting: Ctrl+L address bar, Ctrl+T new tab, Ctrl+W close tab, Ctrl+Tab next tab, Alt+Tab switch window, Ctrl+F find, PageDown scroll, Alt+Left back, F5 refresh. Several steps (key, text, click) go in ONE reply."#,
            json!({"chord":{"type":"array","items":string}}),
            &["chord"],
        ),
        function("text", "Type text", json!({"text":string}), &["text"]),
        function(
            "inspect",
            "Inspect the screen or target",
            json!({"target":target}),
            &[],
        ),
        function(
            "wait",
            "Wait for a whole number of milliseconds",
            json!({"ms":{"type":"integer","minimum":0}}),
            &["ms"],
        ),
        function("stop", "Stop the task", json!({}), &[]),
        function(
            "circle",
            &drawing("Draw a circle at a point in [0,1] with radius_px > 0."),
            json!({"center":point,"radius_px":{"type":"number","description":"Radius in pixels, greater than zero."}}),
            &["center", "radius_px"],
        ),
        function(
            "box",
            &drawing("Outline a rectangle in desktop pixels."),
            json!({"bounds":rect}),
            &["bounds"],
        ),
        function(
            "arrow",
            &drawing("Draw an arrow between points in [0,1]."),
            json!({"from":point,"to":point}),
            &["from", "to"],
        ),
        function(
            "label",
            &drawing("Place a text label at a point in [0,1]."),
            json!({"at":point,"text":string}),
            &["at", "text"],
        ),
        function(
            "point",
            &drawing("Point at a spot on the screen with a ring and a dot. Use it to show the person where something is."),
            json!({"at":point}),
            &["at"],
        ),
        function(
            "write",
            &drawing("Write plain text anywhere on the screen, top-left corner at a point in [0,1]. Use it to say something on the desktop."),
            json!({"at":point,"text":string}),
            &["at", "text"],
        ),
        function(
            "style",
            "Change the colour and size of the text shown on screen (your reply text and written text). Colour is a word such as red or blue, or #rrggbb. Size is bigger, smaller, or a pixel height from 12 to 96.",
            json!({"color":string,"size":{"description":"bigger, smaller, or a number of pixels","type":["string","integer"]}}),
            &[],
        ),
        function(
            "annotate",
            "Draw up to 16 shapes in one update. Use at most one drawing tool call per turn. Points use [0,1], boxes use desktop pixels, and radius_px > 0.",
            json!({"shapes":{
                "type":"array",
                "description":"1 to 16 overlay shapes; each item supplies one of circle, box, arrow, label, point, text, or art. circle/box/arrow are plain outlines. To DRAW something in colour (a rocket, a house, a logo) use art: one art item holds up to 60 parts. Each part is {\"shape\":\"polygon\"|\"line\"|\"disc\",\"points\":[{x,y},...] (polygon 3+, line 2+, disc 1 centre),\"radius_px\":N (disc only),\"color\":\"red\" or \"#rrggbb\" (every part its own colour),\"filled\":true,\"anim\":\"none\"|\"flicker\" (flames)|\"pulse\"|\"fade\"|{\"type\":\"move\",\"dx\":0,\"dy\":-0.4,\"secs\":3,\"repeat\":false} (slide by fractions of the screen; give every part of one object the same move so it travels as one)}. Points are screen fractions in [0,1]. Drawings stay on screen until the person says clear. You cannot do 3D, shading or free curves: say so plainly instead of guessing.",
                "items":{"type":"object","properties":{
                    "circle":{"type":"object","properties":{
                        "center":point,"radius_px":{"type":"number"}
                    },"required":["center","radius_px"]},
                    "box":{"type":"object","properties":{"bounds":rect},"required":["bounds"]},
                    "arrow":{"type":"object","properties":{"from":point,"to":point},"required":["from","to"]},
                    "label":{"type":"object","properties":{"at":point,"text":string},"required":["at","text"]},
                    "point":{"type":"object","properties":{"at":point},"required":["at"]},
                    "text":{"type":"object","properties":{"at":point,"text":string},"required":["at","text"]},
                    "art":{"type":"object","properties":{"parts":{"type":"array","items":{"type":"object"}}},"required":["parts"]}
                }}
            }}),
            &["shapes"],
        ),
        function("clear", &drawing("Clear the annotations."), json!({}), &[]),
        function(
            "open_help",
            "Open the help of the app in front (presses F1) and report the help window that appeared. Use it when you do not know how to use the app, then read the help on the next screenshot. Says plainly when the app has no help.",
            json!({"topic":{"type":"string","description":"Optional: what you want to learn, for the record."}}),
            &[],
        ),
        function(
            "semantic_action",
            "Request a native action such as focus_window, launch_app, open_url or clipboard_paste. launch_app takes the app's plain name (WhatsApp, Discord) and opens the installed desktop app; prefer it over the website. Use click or key to minimize or close a window. open_url accepts up to six links separated by spaces and opens them all as new tabs at once: when a task needs several pages (two recipes, compare two sites), open them all in ONE open_url (search links are fine, e.g. https://www.google.com/search?q=chocolate+cake+recipe), never one page per turn.",
            json!({
                "intent":string,
                "target":{"type":"string","description":"Plain text such as a window title, application name, URL or paste content."},
                "expected_effect":{"type":"string","description":"Describe the expected change for verification."}
            }),
            &["intent", "target", "expected_effect"],
        ),
    ];
    // Follow me OFF block (Jarvis 1.5.1): tools for Jarvis's own browser window. Keep this block last.
    list.extend(browser_declarations());
    list
}

fn browser_declarations() -> Vec<Value> {
    let number = json!({"type":"number"});
    let string = json!({"type":"string"});
    let function = |name: &str, description: &str, properties: Value| {
        json!({"name":name,"description":description,"parameters":{"type":"object","properties":properties}})
    };
    vec![
        function("browser_open", "Follow me OFF only: open a web address in your own background browser window and get a screenshot of it.", json!({"url":string})),
        function("browser_screenshot", "Follow me OFF only: a fresh screenshot of your own browser window.", json!({})),
        function("browser_scroll", "Follow me OFF only: scroll your own browser window by dy pixels (negative is up).", json!({"dy":number})),
        function("browser_click", "Follow me OFF only: click in your own browser window at x,y as fractions 0 to 1 of the screenshot, or on the element matching a CSS selector.", json!({"x":number,"y":number,"selector":string})),
        function("browser_type", "Follow me OFF only: type text into the focused field of your own browser window, after clicking selector if given.", json!({"text":string,"selector":string})),
        function("browser_eval", "Follow me OFF only: run a small JavaScript expression in your own browser window and return its value.", json!({"js":string})),
    ]
}

/// Jarvis 1.5.1 (Suite K1, real Claude): Claude sent scroll delta -1500 meaning pixels; Jarvis turned that into
/// 1500 wheel notches at ~30 ms each and the task hung 47 s then paused. A delta of 60 or more is read as pixels
/// or wheel units (120 per notch), and no scroll is ever more than 25 notches.
fn notches(delta: i32) -> i32 {
    const MAX: i32 = 25;
    let n = if delta.abs() >= 60 { (delta.abs() + 60) / 120 } else { delta.abs() };
    delta.signum() * n.clamp(if delta == 0 { 0 } else { 1 }, MAX)
}

#[cfg(test)]
mod notch_tests {
    #[test]
    fn a_pixel_sized_scroll_is_read_as_notches_and_capped() {
        assert_eq!(super::notches(-1500), -13);
        assert_eq!(super::notches(-5), -5);
        assert_eq!(super::notches(3), 3);
        assert_eq!(super::notches(-40), -25);
        assert_eq!(super::notches(120), 1);
        assert_eq!(super::notches(0), 0);
        assert_eq!(super::notches(-100000), -25);
    }
}

// Only declared field names and numbers in numeric fields are safe to show.
// The schema also bounds recursion and output size regardless of the payload.
fn sanitized(args: &Value, schema: &Value) -> Value {
    match args {
        Value::Object(fields) => {
            let mut summary = serde_json::Map::new();
            if let Some(properties) = schema["properties"].as_object() {
                for (key, property) in properties {
                    if let Some(value) = fields.get(key) {
                        summary.insert(key.clone(), sanitized(value, property));
                    }
                }
            }
            if fields.len() > summary.len() {
                summary.insert("extra_fields".into(), json!(fields.len() - summary.len()));
            }
            Value::Object(summary)
        }
        Value::Number(_) if matches!(schema["type"].as_str(), Some("number" | "integer")) => {
            args.clone()
        }
        Value::Number(_) => json!("<number>"),
        Value::String(_) => json!("<string>"),
        Value::Array(items) => json!({"items":items.len()}),
        Value::Bool(_) | Value::Null => args.clone(),
    }
}

pub(super) fn warn_rejected(name: &str, args: &Value, error: &ModelError) {
    let tool = declarations()
        .into_iter()
        .find(|tool| tool["name"] == name)
        .unwrap_or_default();
    tracing::warn!(
        tool = tool["name"].as_str().unwrap_or("<unknown>"),
        reason = %error,
        args = %sanitized(args, &tool["parameters"]),
        "Rejected desktop tool call"
    );
}

pub(super) fn update(name: &str, args: Value) -> Result<Update, ModelError> {
    parse(name, &args)
        .and_then(validated)
        .inspect_err(|error| warn_rejected(name, &args, error))
}

fn invalid(message: impl Into<String>) -> ModelError {
    ModelError::Protocol(message.into())
}

// Live can encode an integer as 1.0. Never round fractional values or
// saturate a conversion. Keep native JSON integers at their full precision.
fn integer<T: TryFrom<i128>>(value: &Value, expected: &str) -> Result<T, ModelError> {
    value
        .as_number()
        .and_then(|n| {
            n.as_i128().or_else(|| {
                let f = n.as_f64()?;
                (f.fract() == 0.0 && f.abs() < (1u64 << 53) as f64).then_some(f as i128)
            })
        })
        .and_then(|n| T::try_from(n).ok())
        .ok_or_else(|| invalid(expected))
}

fn point(value: &Value, field: &str) -> Result<NormPoint, ModelError> {
    let axis = |key: &str| {
        value[key]
            .as_f64()
            .ok_or_else(|| invalid(format!("{field}.{key} must be a number in [0,1]")))
    };
    Ok(NormPoint {
        x: axis("x")?,
        y: axis("y")?,
    })
}

fn rect(value: &Value, field: &str) -> Result<Rect, ModelError> {
    Ok(Rect {
        x: integer(
            &value["x"],
            &format!("{field}.x must be a signed 32-bit pixel coordinate"),
        )?,
        y: integer(
            &value["y"],
            &format!("{field}.y must be a signed 32-bit pixel coordinate"),
        )?,
        width: integer(
            &value["width"],
            &format!("{field}.width must be a positive 32-bit integer in pixels"),
        )?,
        height: integer(
            &value["height"],
            &format!("{field}.height must be a positive 32-bit integer in pixels"),
        )?,
    })
}

/// FIX-CLASS drawing-one-colour-outline-only (7b5c0, 19 Dec 2026; FOUNDER-RULE Joel 19 Dec 2026: "rocket drawn in one
/// colour only"): art parts carry their own colour, fill and animation. OWNER: brain/tools.rs art_parts
/// TEST: cargo test --lib art_
fn art_point(v: &Value, field: &str) -> Result<NormPoint, ModelError> {
    if let Some(pair) = v.as_array().filter(|a| a.len() == 2) {
        if let (Some(x), Some(y)) = (pair[0].as_f64(), pair[1].as_f64()) {
            return Ok(NormPoint { x, y });
        }
    }
    point(v, field)
}

fn art_anim(v: &Value, field: &str) -> Result<crate::overlay::art::Anim, ModelError> {
    use crate::overlay::art::Anim;
    let (name, body) = match v {
        Value::Null => return Ok(Anim::None),
        Value::String(s) => (s.as_str(), &Value::Null),
        Value::Object(_) => (v["type"].as_str().unwrap_or("move"), v),
        _ => return Err(invalid(format!("{field}.anim must be a word or an object"))),
    };
    Ok(match name {
        "none" | "" => Anim::None,
        "flicker" | "flame" => Anim::Flicker,
        "pulse" => Anim::Pulse,
        "fade" => Anim::Fade,
        "move" | "slide" => Anim::Move {
            dx: body["dx"].as_f64().unwrap_or(0.0),
            dy: body["dy"].as_f64().unwrap_or(0.0),
            secs: body["secs"].as_f64().unwrap_or(2.0),
            repeat: body["repeat"].as_bool().unwrap_or(false),
        },
        other => return Err(invalid(format!("{field}.anim '{other}' is not one of none, flicker, pulse, fade, move"))),
    })
}

pub(super) fn art_parts(value: &Value, prefix: &str) -> Result<Vec<crate::overlay::art::ArtPart>, ModelError> {
    use crate::overlay::art::{ArtKind, ArtPart};
    let Some(list) = value.as_array().filter(|a| !a.is_empty() && a.len() <= crate::overlay::art::MAX_PARTS) else {
        return Err(invalid(format!("{prefix}.art.parts must hold 1 to {} parts", crate::overlay::art::MAX_PARTS)));
    };
    let mut out = Vec::with_capacity(list.len());
    for (i, part) in list.iter().enumerate() {
        let field = format!("{prefix}.art.parts[{i}]");
        let kind = match part["shape"].as_str().unwrap_or("polygon") {
            "polygon" | "poly" => ArtKind::Polygon,
            "line" => ArtKind::Line,
            "disc" | "circle" => ArtKind::Disc,
            other => return Err(invalid(format!("{field}.shape '{other}' is not polygon, line or disc"))),
        };
        let points = part["points"]
            .as_array()
            .ok_or_else(|| invalid(format!("{field}.points must be an array")))?
            .iter()
            .enumerate()
            .map(|(j, p)| art_point(p, &format!("{field}.points[{j}]")))
            .collect::<Result<Vec<_>, _>>()?;
        let color = match part["color"].as_str() {
            Some(name) => crate::overlay::drawing::colour_by_name(name)
                .ok_or_else(|| invalid(format!("{field}.color '{name}' is not a colour I know: use a plain colour word or #rrggbb")))?,
            None => [255, 255, 255],
        };
        let filled = part["filled"].as_bool().unwrap_or(kind != ArtKind::Line);
        let radius_px = part["radius_px"].as_f64().unwrap_or(0.0);
        let anim = art_anim(&part["anim"], &field)?;
        let built = ArtPart { kind, points, radius_px, color, filled, anim };
        if !crate::overlay::art::part_valid(&built) {
            return Err(invalid(format!("{field} is not drawable: polygons need 3+ points, lines 2+, a disc one point and a radius, every point inside [0,1]")));
        }
        out.push(built);
    }
    if crate::testhook::enabled() {
        use crate::overlay::art::Anim;
        let n = |f: fn(&Anim) -> bool| out.iter().filter(|p| f(&p.anim)).count();
        let colours: std::collections::HashSet<[u8; 3]> = out.iter().map(|p| p.color).collect();
        crate::testhook::log_always("art_parts", format!("parts={} colours={} flicker={} pulse={} fade={} move={}", out.len(), colours.len(), n(|a| matches!(a, Anim::Flicker)), n(|a| matches!(a, Anim::Pulse)), n(|a| matches!(a, Anim::Fade)), n(|a| matches!(a, Anim::Move { .. }))));
    }
    Ok(out)
}

fn overlay_shape(value: &Value, index: usize) -> Result<OverlayShape, ModelError> {
    let prefix = format!("shapes[{index}]");
    let Some(entries) = value.as_object().filter(|entries| entries.len() == 1) else {
        return Err(invalid(format!(
            "{prefix} must be an object specifying exactly one of circle, box, arrow, label, point, text or art"
        )));
    };
    let (kind, body) = entries.iter().next().expect("checked len == 1");
    let kind = match kind.as_str() {
        "circle" | "box" | "arrow" | "label" | "point" | "text" | "art" => kind.as_str(),
        _ => {
            return Err(invalid(format!(
                "{prefix} must specify one of circle, box, arrow, label, point, text or art"
            )));
        }
    };
    if !body.is_object() {
        return Err(invalid(format!("{prefix}.{kind} must be a JSON object")));
    }
    match kind {
        "art" => Ok(OverlayShape::Art { parts: art_parts(&body["parts"], &prefix)? }),
        "circle" => Ok(OverlayShape::Circle {
            center: point(&body["center"], &format!("{prefix}.circle.center"))?,
            radius_px: body["radius_px"].as_f64().ok_or_else(|| {
                invalid(format!(
                    "{prefix}.circle.radius_px must be a positive number in pixels"
                ))
            })?,
        }),
        "box" => Ok(OverlayShape::Box {
            bounds: rect(&body["bounds"], &format!("{prefix}.box.bounds"))?,
        }),
        "arrow" => Ok(OverlayShape::Arrow {
            from: point(&body["from"], &format!("{prefix}.arrow.from"))?,
            to: point(&body["to"], &format!("{prefix}.arrow.to"))?,
        }),
        "label" => Ok(OverlayShape::Label {
            at: point(&body["at"], &format!("{prefix}.label.at"))?,
            text: body["text"]
                .as_str()
                .map(String::from)
                .ok_or_else(|| invalid(format!("{prefix}.label.text must be a string")))?,
        }),
        "point" => Ok(OverlayShape::Point {
            at: point(&body["at"], &format!("{prefix}.point.at"))?,
        }),
        "text" => Ok(OverlayShape::Text {
            at: point(&body["at"], &format!("{prefix}.text.at"))?,
            text: body["text"]
                .as_str()
                .map(String::from)
                .ok_or_else(|| invalid(format!("{prefix}.text.text must be a string")))?,
        }),
        _ => Err(invalid(format!(
            "{prefix} must specify one of circle, box, arrow, label, point, text or art"
        ))),
    }
}

fn style_args(args: &Value) -> Result<crate::overlay::StyleChange, ModelError> {
    use crate::overlay::{SizeChange, StyleChange, drawing::colour_by_name};
    let color = match args.get("color") {
        None | Some(Value::Null) => None,
        Some(value) => Some(
            value
                .as_str()
                .and_then(colour_by_name)
                .ok_or_else(|| invalid("color must be a colour word such as red, or #rrggbb"))?,
        ),
    };
    let size = match args.get("size") {
        None | Some(Value::Null) => None,
        Some(Value::String(word)) => Some(match word.trim().to_ascii_lowercase().as_str() {
            "bigger" | "larger" => SizeChange::Bigger,
            "smaller" => SizeChange::Smaller,
            other => SizeChange::Px(
                other
                    .trim_end_matches("px")
                    .trim()
                    .parse()
                    .map_err(|_| invalid("size must be bigger, smaller or a number of pixels"))?,
            ),
        }),
        Some(number) => Some(SizeChange::Px(
            number
                .as_u64()
                .and_then(|n| u32::try_from(n).ok())
                .ok_or_else(|| invalid("size must be bigger, smaller or a number of pixels"))?,
        )),
    };
    if color.is_none() && size.is_none() {
        return Err(invalid("style needs a color or a size"));
    }
    Ok(StyleChange { color, size })
}

fn target(value: &Value, field: &str) -> Result<Target, ModelError> {
    if let Some(query) = value.as_str() {
        return Ok(Target::Query(query.into()));
    }
    if let Some(fields) = value.as_object().filter(|fields| fields.len() == 1) {
        if let Some(query) = fields.get("query").and_then(Value::as_str) {
            return Ok(Target::Query(query.into()));
        }
        if let Some(p) = fields.get("point") {
            return point(p, &format!("{field}.point")).map(Target::Point);
        }
    }
    Err(invalid(format!(
        r#"{field} must contain exactly one of {{"query":"label"}} or {{"point":{{"x":0.5,"y":0.5}}}} with coordinates in [0,1]"#
    )))
}

fn parse(name: &str, args: &Value) -> Result<Update, ModelError> {
    if !args.is_object() {
        return Err(invalid("Tool arguments must be a JSON object"));
    }
    let string = |key: &str| {
        args[key]
            .as_str()
            .map(String::from)
            .ok_or_else(|| invalid(format!("{key} must be a string")))
    };
    let action = match name {
        "annotate" => {
            let shapes = match args.get("shapes") {
                Some(Value::Array(shapes)) if !shapes.is_empty() && shapes.len() <= 16 => shapes,
                _ => {
                    return Err(invalid(
                        "shapes must contain a non-empty array of 1 to 16 overlay shapes",
                    ));
                }
            };
            let changes = shapes
                .iter()
                .enumerate()
                .map(|(i, shape)| overlay_shape(shape, i))
                .collect::<Result<Vec<_>, _>>()?;
            return Ok(Update::SceneDelta {
                base_revision: 0,
                changes,
            });
        }
        "open_help" => {
            let topic = args.get("topic").and_then(Value::as_str).map(str::trim).filter(|t| !t.is_empty());
            return Ok(Update::SemanticAction {
                intent: "open_help".into(),
                target: topic.unwrap_or("help").chars().take(200).collect(),
                expected_effect: "The help of the app in front opens.".into(),
            });
        }
        // Jarvis 1.4.0: the short form Claude reaches for first ({"name":"open_url","args":{"target":"..."}}),
        // fewer words to write before the action runs, and never an unknown tool.
        intent @ ("open_url" | "launch_app" | "focus_window" | "clipboard_paste") => {
            let target = ["target", "url", "app", "name", "title", "text"]
                .iter()
                .find_map(|k| args[*k].as_str())
                .map(String::from)
                .ok_or_else(|| invalid("target must be a string"))?;
            let expected_effect = args["expected_effect"].as_str().map(String::from).unwrap_or_else(|| format!("{intent}: {target}"));
            return Ok(Update::SemanticAction { intent: intent.into(), target, expected_effect });
        }
        "semantic_action" => {
            return Ok(Update::SemanticAction {
                intent: string("intent")?,
                target: string("target")?,
                expected_effect: string("expected_effect")?,
            });
        }
        // Follow me OFF (Jarvis 1.5.1): carried as a semantic action so the gate sees the words, and run by control.
        tool if crate::browser::is_tool(tool) => {
            let target = args.to_string();
            if target.len() > 20_000 {
                return Err(invalid("browser tool arguments are too long"));
            }
            return Ok(Update::SemanticAction {
                intent: tool.into(),
                target,
                expected_effect: args["expected_effect"].as_str().map(String::from).unwrap_or_else(|| format!("{tool} done")),
            });
        }
        "text" => Action::Text(string("text")?),
        "wait" => Action::Wait(Duration::from_millis(integer(
            &args["ms"],
            "ms must be a nonnegative integer in milliseconds",
        )?)),
        "stop" => Action::Stop,
        "clear" => Action::Clear,
        "move" => Action::Move {
            target: target(&args["target"], "target")?,
        },
        "click" => Action::Click {
            target: target(&args["target"], "target")?,
            button: match args.get("button") {
                None | Some(Value::Null) => MouseButton::Left,
                Some(value) => match value.as_str() {
                    Some("left") => MouseButton::Left,
                    Some("middle") => MouseButton::Middle,
                    Some("right") => MouseButton::Right,
                    _ => return Err(invalid("button must be left, middle or right")),
                },
            },
            count: match args.get("count") {
                None | Some(Value::Null) => 1,
                Some(n) => integer(n, "count must be an integer in [1,255]")?,
            },
        },
        "drag" => Action::Drag {
            from: target(&args["from"], "from")?,
            to: target(&args["to"], "to")?,
        },
        "scroll" => Action::Scroll {
            target: target(&args["target"], "target")?,
            delta: notches(integer(&args["delta"], "delta must be a signed 32-bit integer")?),
        },
        "key" => Action::Key {
            chord: Vec::<String>::deserialize(&args["chord"]).map_err(|_| {
                invalid(r#"chord must be an array of key names, e.g. ["Ctrl","L"]"#)
            })?,
        },
        "inspect" => Action::Inspect {
            target: args
                .get("target")
                .filter(|v| !v.is_null())
                .map(|v| target(v, "target"))
                .transpose()?,
        },
        "circle" => Action::Circle {
            center: point(&args["center"], "center")?,
            radius_px: args["radius_px"]
                .as_f64()
                .ok_or_else(|| invalid("radius_px must be a positive number in pixels"))?,
        },
        "box" => Action::Box {
            bounds: rect(&args["bounds"], "bounds")?,
        },
        "arrow" => Action::Arrow {
            from: point(&args["from"], "from")?,
            to: point(&args["to"], "to")?,
        },
        "label" => Action::Label {
            at: point(&args["at"], "at")?,
            text: string("text")?,
        },
        "point" => Action::Point {
            at: point(&args["at"], "at")?,
        },
        "write" => Action::Write {
            at: point(&args["at"], "at")?,
            text: string("text")?,
        },
        "style" => Action::Style(style_args(args)?),
        _ => {
            return Err(invalid(
                "Unknown desktop tool. Use a declared function name.",
            ));
        }
    };
    Ok(Update::Ready(action))
}

pub fn valid_point(p: NormPoint) -> bool {
    (0.0..=1.0).contains(&p.x) && (0.0..=1.0).contains(&p.y)
}

fn check_point(field: &str, p: NormPoint) -> Result<(), ModelError> {
    if valid_point(p) {
        return Ok(());
    }
    let axis = if (0.0..=1.0).contains(&p.x) { "y" } else { "x" };
    Err(invalid(format!(
        "{field}.{axis} must be in [0,1]. Express x and y as fractions of screen width and height."
    )))
}

fn check_target(field: &str, target: &Target) -> Result<(), ModelError> {
    match target {
        Target::Point(p) => check_point(&format!("{field}.point"), *p),
        Target::Query(query) if query.trim().is_empty() => {
            Err(invalid(format!("{field}.query must be a nonblank string")))
        }
        Target::Query(_) => Ok(()),
    }
}

fn valid_circle(center: NormPoint, radius_px: f64) -> bool {
    valid_point(center) && radius_px.is_finite() && radius_px > 0.0
}

/// Also check typed updates arriving from the aggregate adapter or batch scene deltas.
pub fn validated(update: Update) -> Result<Update, ModelError> {
    // Only the aggregate gateway supplies typed cancellations here. Preserve
    // the distinction from the locally generated Live tool withdrawal even
    // when the gateway happens to send the same reason.
    if let Update::Cancelled(reason) = &update
        && reason == Update::LIVE_TOOL_CANCELLED
    {
        return Ok(Update::Cancelled(format!("Gateway: {reason}")));
    }
    if let Update::SemanticAction {
        intent,
        target,
        expected_effect,
    } = &update
    {
        if intent.trim().is_empty() {
            return Err(invalid("intent must be a nonblank string"));
        }
        if target.trim().is_empty() && !intent.eq_ignore_ascii_case("clipboard_paste") {
            return Err(invalid("target must be a nonblank string"));
        }
        if expected_effect.trim().is_empty() {
            return Err(invalid("expected_effect must describe the expected change"));
        }
    }
    if let Update::SceneDelta { changes, .. } = &update {
        for (i, shape) in changes.iter().enumerate() {
            match shape {
                OverlayShape::Circle { center, radius_px } => {
                    check_point(&format!("shapes[{i}].circle.center"), *center)?;
                    if !valid_circle(*center, *radius_px) {
                        return Err(invalid(format!(
                            "shapes[{i}].circle.radius_px must be a positive number in pixels"
                        )));
                    }
                }
                OverlayShape::Box { bounds } => {
                    if bounds.width == 0 || bounds.height == 0 {
                        return Err(invalid(format!(
                            "shapes[{i}].box.bounds.width and .height must be positive pixel counts"
                        )));
                    }
                }
                OverlayShape::Arrow { from, to } => {
                    check_point(&format!("shapes[{i}].arrow.from"), *from)?;
                    check_point(&format!("shapes[{i}].arrow.to"), *to)?;
                }
                OverlayShape::Label { at, .. } => {
                    check_point(&format!("shapes[{i}].label.at"), *at)?;
                }
                OverlayShape::Point { at } | OverlayShape::Text { at, .. } => {
                    check_point(&format!("shapes[{i}].at"), *at)?;
                }
                OverlayShape::Art { parts } => {
                    if !crate::overlay::art::valid(parts) {
                        return Err(invalid(format!("shapes[{i}].art is not drawable")));
                    }
                }
            }
        }
        return Ok(update);
    }
    let Update::Ready(action) = &update else {
        return Ok(update);
    };
    match action {
        Action::Click { count: 0, .. } => {
            return Err(invalid("count must be an integer in [1,255]"));
        }
        Action::Click { target, .. }
        | Action::Move { target }
        | Action::Scroll { target, .. }
        | Action::Inspect {
            target: Some(target),
        } => check_target("target", target)?,
        Action::Drag { from, to } => {
            check_target("from", from)?;
            check_target("to", to)?;
        }
        Action::Key { chord } => {
            if chord.is_empty() || chord.iter().any(|k| k.trim().is_empty()) {
                return Err(invalid(
                    "chord must be a nonempty array of nonblank key names",
                ));
            }
        }
        Action::Circle { center, radius_px } => {
            check_point("center", *center)?;
            if !valid_circle(*center, *radius_px) {
                return Err(invalid("radius_px must be a positive number in pixels"));
            }
        }
        Action::Box { bounds } => {
            if bounds.width == 0 || bounds.height == 0 {
                return Err(invalid(
                    "bounds.width and bounds.height must be positive pixel counts",
                ));
            }
        }
        Action::Arrow { from, to } => {
            check_point("from", *from)?;
            check_point("to", *to)?;
        }
        Action::Label { at, .. } | Action::Point { at } | Action::Write { at, .. } => {
            check_point("at", *at)?
        }
        Action::Style(_) => {}
        Action::Inspect { target: None }
        | Action::Text(_)
        | Action::Wait(_)
        | Action::Stop
        | Action::Clear => {}
    }
    Ok(update)
}

#[derive(Default, Clone, Copy)]
pub(super) struct Scene {
    pub observation_id: Option<u64>,
    pub revision: u64,
}

impl Scene {
    pub fn event(
        self,
        ctx: &Ctx,
        seq: &mut u64,
        command_id: String,
        mut update: Update,
    ) -> BrainEvent {
        *seq += 1;
        if let Update::SceneDelta { base_revision, .. } = &mut update {
            *base_revision = self.revision;
        }
        BrainEvent::Update {
            envelope: Envelope {
                session_id: ctx.session_id.clone(),
                generation_id: ctx.generation_id,
                seq: *seq,
                command_id,
                observation_id: self.observation_id,
                scene_revision: self.revision,
            },
            update,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn point_write_and_style_tools_parse_and_bad_ones_are_rejected() {
        let ok = |name: &str, args: Value| parse(name, &args).and_then(validated);
        assert!(matches!(ok("point", json!({"at":{"x":0.2,"y":0.3}})), Ok(Update::Ready(Action::Point { .. }))));
        assert!(matches!(
            ok("write", json!({"at":{"x":0.2,"y":0.3},"text":"Yes, I can hear you"})),
            Ok(Update::Ready(Action::Write { .. }))
        ));
        assert!(matches!(ok("style", json!({"color":"red","size":"bigger"})), Ok(Update::Ready(Action::Style(_)))));
        assert!(matches!(ok("style", json!({"size":30})), Ok(Update::Ready(Action::Style(_)))));
        // planted: nothing to change, an unknown colour, and a point off the screen are all refused
        assert!(ok("style", json!({})).is_err());
        assert!(ok("style", json!({"color":"not a colour"})).is_err());
        assert!(ok("point", json!({"at":{"x":1.5,"y":0.3}})).is_err());
        assert!(ok("annotate", json!({"shapes":[{"point":{"at":{"x":0.1,"y":0.1}}},{"text":{"at":{"x":0.1,"y":0.1},"text":"hi"}}]})).is_ok());
    }

    #[test]
    fn scene_delta_allows_clear_and_checks_every_shape() {
        let delta = |changes| Update::SceneDelta {
            base_revision: 13,
            changes,
        };
        assert_eq!(validated(delta(vec![])).unwrap(), delta(vec![]));
        let circle = |radius_px| OverlayShape::Circle {
            center: NormPoint { x: 0.5, y: 0.5 },
            radius_px,
        };
        assert!(validated(delta(vec![circle(0.5); 17])).is_ok());
        assert!(validated(delta(vec![circle(0.5), circle(f64::INFINITY)])).is_err());
    }

    #[test]
    fn open_help_is_declared_and_becomes_a_native_help_action() {
        assert!(declarations().iter().any(|t| t["name"] == "open_help"));
        match update("open_help", json!({"topic":"how to make a table"})).unwrap() {
            Update::SemanticAction { intent, target, .. } => {
                assert_eq!(intent, "open_help");
                assert_eq!(target, "how to make a table");
            }
            other => panic!("{other:?}"),
        }
        // No topic is fine; a blank topic still gives a nonblank target so validation passes.
        assert!(update("open_help", json!({})).is_ok());
        assert!(update("open_help", json!({"topic":"   "})).is_ok());
        // Planted: arguments that are not an object are rejected, never run as help.
        assert!(update("open_help", json!("F1")).is_err());
    }

    #[test]
    fn annotate_requires_one_to_sixteen_shapes() {
        let shape = json!({"circle":{"center":{"x":0.5,"y":0.5},"radius_px":0.5}});
        for count in [0, 16, 17] {
            let args = json!({"shapes":vec![shape.clone(); count]});
            assert_eq!(update("annotate", args).is_ok(), count == 16, "{count}");
        }
        assert!(update("annotate", json!({})).is_err());
        assert!(update("annotate", json!({"shapes":shape})).is_err());
    }

    #[test]
    fn annotate_reuses_strict_field_parsers_and_reports_indexed_paths() {
        assert_eq!(
            update(
                "annotate",
                json!({"shapes":[
                    {"box":{"bounds":{"x":-5.0,"y":0,"width":8.0,"height":1}}}
                ]})
            )
            .unwrap(),
            Update::SceneDelta {
                base_revision: 0,
                changes: vec![OverlayShape::Box {
                    bounds: Rect {
                        x: -5,
                        y: 0,
                        width: 8,
                        height: 1,
                    },
                }],
            }
        );

        let err = update(
            "annotate",
            json!({"shapes":[{"circle":{"center":[0.5, 0.5],"radius_px":12}}]}),
        )
        .unwrap_err();
        assert!(
            err.to_string().contains("shapes[0].circle.center.x"),
            "{err}"
        );

        let err = update(
            "annotate",
            json!({"shapes":[
                {"label":{"at":{"x":0.1,"y":0.2},"text":"ok"}},
                {"circle":{"center":{"x":0.5,"y":0.5},"radius_px":null}}
            ]}),
        )
        .unwrap_err();
        assert!(
            err.to_string().contains("shapes[1].circle.radius_px"),
            "{err}"
        );

        let err = update(
            "annotate",
            json!({"shapes":[
                {"circle":{"center":{"x":0.5,"y":0.5},"radius_px":4},"clear":{}}
            ]}),
        )
        .unwrap_err();
        assert!(err.to_string().contains("shapes[0]"), "{err}");

        let err = update("annotate", json!({"shapes":["bad"]})).unwrap_err();
        assert!(err.to_string().contains("shapes[0]"), "{err}");

        let err = update("annotate", json!({"shapes":[{"PRIVATE":null}]})).unwrap_err();
        assert!(
            err.to_string().contains("shapes[0]") && !err.to_string().contains("PRIVATE"),
            "{err}"
        );
    }
}

#[cfg(test)]
mod art_tests {
    use super::*;

    fn rocket() -> Value {
        json!({"shapes":[{"art":{"parts":[
            {"shape":"polygon","points":[{"x":0.5,"y":0.3},{"x":0.54,"y":0.5},{"x":0.46,"y":0.5}],"color":"white","filled":true},
            {"shape":"disc","points":[{"x":0.5,"y":0.4}],"radius_px":12,"color":"blue","filled":true},
            {"shape":"polygon","points":[[0.47,0.5],[0.53,0.5],[0.5,0.58]],"color":"orange","filled":true,"anim":"flicker"},
            {"shape":"line","points":[{"x":0.4,"y":0.7},{"x":0.6,"y":0.7}],"color":"#00ff00","anim":{"type":"move","dx":0,"dy":-0.2,"secs":3}}
        ]}}]})
    }

    #[test]
    fn art_a_rocket_with_colours_flames_and_a_move_is_read() {
        let Update::SceneDelta { changes, .. } = update("annotate", rocket()).unwrap() else { panic!("not a scene delta") };
        let OverlayShape::Art { parts } = &changes[0] else { panic!("not art") };
        assert_eq!(parts.len(), 4);
        let colours: std::collections::HashSet<_> = parts.iter().map(|p| p.color).collect();
        assert!(colours.len() >= 4, "every part its own colour: {colours:?}");
        assert!(parts[2].anim == crate::overlay::art::Anim::Flicker && parts[2].filled);
        assert!(matches!(parts[3].anim, crate::overlay::art::Anim::Move { dy, .. } if dy < 0.0));
    }

    #[test]
    fn art_bad_drawings_are_refused_in_plain_words() {
        let off = json!({"shapes":[{"art":{"parts":[{"shape":"polygon","points":[{"x":0.1,"y":0.1},{"x":2.0,"y":0.1},{"x":0.3,"y":0.3}],"color":"red"}]}}]});
        assert!(update("annotate", off).is_err());
        let colour = json!({"shapes":[{"art":{"parts":[{"shape":"disc","points":[{"x":0.5,"y":0.5}],"radius_px":5,"color":"sparkle-blue"}]}}]});
        assert!(format!("{:?}", update("annotate", colour).unwrap_err()).contains("sparkle-blue"));
        let empty = json!({"shapes":[{"art":{"parts":[]}}]});
        assert!(update("annotate", empty).is_err());
    }
}
