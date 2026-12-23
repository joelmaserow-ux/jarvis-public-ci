//! Follow me OFF (Jarvis 1.5.1, Joel 19 Dec 2026: "a button I can toggle on and off").
//!
//! Jarvis works in its OWN Chrome or Edge window, with its own profile, and drives it over the Chrome DevTools
//! Protocol on 127.0.0.1:9333. Nothing here uses SendInput, so the person's mouse, keyboard and focus are left
//! alone. The websocket client is a small hand written one (text frames only) so no new dependency is needed.
use base64::Engine;
use serde_json::{Value, json};
use std::time::Duration;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpStream;

pub const PORT: u16 = 9333;
const CALL_TIMEOUT: Duration = Duration::from_secs(20);
const MAX_MESSAGE: usize = 64 * 1024 * 1024;

/// The tools Claude gets in Follow me OFF mode.
pub const TOOLS: [&str; 6] = [
    "browser_open",
    "browser_screenshot",
    "browser_scroll",
    "browser_click",
    "browser_type",
    "browser_eval",
];

pub fn is_tool(name: &str) -> bool {
    TOOLS.contains(&name)
}

/// What Claude is told at the start of a task when Follow me is OFF. None when it is ON.
pub fn mode_note() -> Option<&'static str> {
    // 1.6.24 idea 21 (Joel: "background window ONLY for tasks > 3 s"): a long web job goes behind his windows.
    (!crate::settings::follow_me() || crate::learn::background()).then_some(MODE_NOTE)
}

pub const MODE_NOTE: &str = "Follow me is OFF: the person is using their own screen, mouse and keyboard, so do not click or type on the desktop and do not switch windows. For anything on the web use the browser tools, which drive your own separate browser window in the background: \
browser_open {\"url\":\"https://...\"} opens a page and returns a screenshot of it; browser_screenshot {} returns a fresh screenshot; \
browser_scroll {\"dy\":600} scrolls down by that many pixels (negative scrolls up); \
browser_click {\"x\":0.5,\"y\":0.4} clicks at that fraction of the screenshot, or {\"selector\":\"button.save\"} clicks that element; \
browser_type {\"text\":\"hello\"} types into the focused field, optionally with \"selector\" to focus a field first; \
browser_eval {\"js\":\"document.title\"} runs a small script and returns its result. Every browser tool returns a screenshot of your window.";

// ---------------------------------------------------------------------------------------------------------------
// Minimal websocket client (RFC 6455): masked text frames out, text/ping/close frames in.

pub(crate) fn encode_frame(opcode: u8, payload: &[u8], mask: [u8; 4]) -> Vec<u8> {
    let mut out = vec![0x80 | opcode];
    match payload.len() {
        n if n < 126 => out.push(0x80 | n as u8),
        n if n <= u16::MAX as usize => {
            out.push(0x80 | 126);
            out.extend((n as u16).to_be_bytes());
        }
        n => {
            out.push(0x80 | 127);
            out.extend((n as u64).to_be_bytes());
        }
    }
    out.extend(mask);
    out.extend(payload.iter().enumerate().map(|(i, b)| b ^ mask[i % 4]));
    out
}

struct Ws {
    stream: TcpStream,
    next_id: u64,
}

impl Ws {
    async fn connect(port: u16, path: &str) -> Result<Self, String> {
        let mut stream = TcpStream::connect(("127.0.0.1", port)).await.map_err(|e| e.to_string())?;
        let key = base64::engine::general_purpose::STANDARD.encode(uuid::Uuid::new_v4().as_bytes());
        let request = format!(
            "GET {path} HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nUpgrade: websocket\r\nConnection: Upgrade\r\nSec-WebSocket-Key: {key}\r\nSec-WebSocket-Version: 13\r\n\r\n"
        );
        stream.write_all(request.as_bytes()).await.map_err(|e| e.to_string())?;
        // The server sends nothing more until we ask, so read the reply head a byte at a time.
        let mut head = Vec::new();
        let mut byte = [0u8; 1];
        while !head.ends_with(b"\r\n\r\n") {
            if head.len() > 8192 {
                return Err("The browser sent a bad reply".into());
            }
            stream.read_exact(&mut byte).await.map_err(|e| e.to_string())?;
            head.push(byte[0]);
        }
        if !String::from_utf8_lossy(&head).starts_with("HTTP/1.1 101") {
            return Err("The browser refused the connection".into());
        }
        Ok(Self { stream, next_id: 0 })
    }

    async fn send_text(&mut self, text: &str) -> Result<(), String> {
        let mask = uuid::Uuid::new_v4().as_bytes()[..4].try_into().unwrap();
        let frame = encode_frame(0x1, text.as_bytes(), mask);
        self.stream.write_all(&frame).await.map_err(|e| e.to_string())
    }

    /// The next complete text message.
    async fn read_message(&mut self) -> Result<String, String> {
        let mut message: Vec<u8> = Vec::new();
        loop {
            let mut head = [0u8; 2];
            self.stream.read_exact(&mut head).await.map_err(|e| e.to_string())?;
            let (fin, opcode) = (head[0] & 0x80 != 0, head[0] & 0x0f);
            let masked = head[1] & 0x80 != 0;
            let length = match head[1] & 0x7f {
                126 => {
                    let mut b = [0u8; 2];
                    self.stream.read_exact(&mut b).await.map_err(|e| e.to_string())?;
                    u16::from_be_bytes(b) as usize
                }
                127 => {
                    let mut b = [0u8; 8];
                    self.stream.read_exact(&mut b).await.map_err(|e| e.to_string())?;
                    u64::from_be_bytes(b) as usize
                }
                n => n as usize,
            };
            if length > MAX_MESSAGE {
                return Err("The browser sent too much data".into());
            }
            let mut mask = [0u8; 4];
            if masked {
                self.stream.read_exact(&mut mask).await.map_err(|e| e.to_string())?;
            }
            let mut payload = vec![0u8; length];
            self.stream.read_exact(&mut payload).await.map_err(|e| e.to_string())?;
            if masked {
                payload.iter_mut().enumerate().for_each(|(i, b)| *b ^= mask[i % 4]);
            }
            match opcode {
                0x0 | 0x1 | 0x2 => {
                    message.extend(payload);
                    if fin {
                        return String::from_utf8(message).map_err(|e| e.to_string());
                    }
                }
                0x9 => {
                    let pong = encode_frame(0xA, &payload, [1, 2, 3, 4]);
                    self.stream.write_all(&pong).await.map_err(|e| e.to_string())?;
                }
                0x8 => return Err("The browser window was closed".into()),
                _ => {}
            }
        }
    }

    /// One CDP command and its result. Events that arrive meanwhile are skipped.
    async fn call(&mut self, method: &str, params: Value) -> Result<Value, String> {
        self.next_id += 1;
        let id = self.next_id;
        self.send_text(&json!({"id": id, "method": method, "params": params}).to_string()).await?;
        let wait = async {
            loop {
                let text = self.read_message().await?;
                let Ok(reply) = serde_json::from_str::<Value>(&text) else { continue };
                if reply["id"].as_u64() != Some(id) {
                    continue;
                }
                if let Some(error) = reply.get("error") {
                    return Err(error["message"].as_str().unwrap_or("The browser reported an error").to_string());
                }
                return Ok(reply["result"].clone());
            }
        };
        tokio::time::timeout(CALL_TIMEOUT, wait).await.map_err(|_| format!("{method} timed out"))?
    }
}

// ---------------------------------------------------------------------------------------------------------------
// The browser process.

async fn http_get(port: u16, path: &str) -> Result<Value, String> {
    let client = reqwest::Client::builder().no_proxy().timeout(Duration::from_secs(3)).build().map_err(|e| e.to_string())?;
    let response = client.get(format!("http://127.0.0.1:{port}{path}")).send().await.map_err(|e| e.to_string())?;
    response.json::<Value>().await.map_err(|e| e.to_string())
}

/// The websocket path of Jarvis's own page, if its browser is already running.
async fn page_socket(port: u16) -> Result<String, String> {
    let list = http_get(port, "/json/list").await?;
    list.as_array()
        .and_then(|targets| targets.iter().find(|t| t["type"] == "page"))
        .and_then(|t| t["webSocketDebuggerUrl"].as_str())
        .and_then(|url| url.split_once(&format!(":{port}")).map(|(_, path)| path.to_string()))
        .ok_or_else(|| "Jarvis's browser has no page open".to_string())
}

/// The command line of Jarvis's own browser window.
pub fn launch_args(profile: &std::path::Path, port: u16, url: &str) -> Vec<String> {
    vec![
        "--new-window".into(),
        format!("--user-data-dir={}", profile.display()),
        format!("--remote-debugging-port={port}"),
        "--no-first-run".into(),
        "--no-default-browser-check".into(),
        // A window nobody is looking at must keep painting, or its screenshots stall.
        "--disable-backgrounding-occluded-windows".into(),
        "--disable-renderer-backgrounding".into(),
        "--disable-background-timer-throttling".into(),
        "--window-size=1280,900".into(),
        url.into(),
    ]
}

#[cfg(target_os = "windows")]
fn browser_exe() -> Option<std::path::PathBuf> {
    let tails = [
        (r"Google\Chrome\Application\chrome.exe"),
        (r"Microsoft\Edge\Application\msedge.exe"),
    ];
    tails.iter().find_map(|tail| {
        ["LOCALAPPDATA", "ProgramFiles", "ProgramFiles(x86)"]
            .iter()
            .filter_map(|var| std::env::var_os(var))
            .map(|root| std::path::PathBuf::from(root).join(tail))
            .find(|path| path.is_file())
    })
}

#[cfg(target_os = "windows")]
fn profile_dir() -> std::path::PathBuf {
    let root = std::env::var_os("LOCALAPPDATA").map(std::path::PathBuf::from).unwrap_or_else(std::env::temp_dir);
    root.join("Jarvis").join("browser")
}

#[cfg(target_os = "windows")]
fn spawn_browser(url: &str) -> Result<(), String> {
    use std::process::{Command, Stdio};
    let exe = browser_exe().ok_or("Jarvis could not find Chrome or Edge on this computer")?;
    let profile = profile_dir();
    let _ = std::fs::create_dir_all(&profile);
    Command::new(exe)
        .args(launch_args(&profile, PORT, url))
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .map(|_| ())
        .map_err(|e| e.to_string())
}

#[cfg(not(target_os = "windows"))]
fn spawn_browser(_url: &str) -> Result<(), String> {
    Err("Jarvis's own browser window only works on Windows".into())
}

/// Make sure Jarvis's own browser is running and return a connection to its page.
async fn session(port: u16, first_url: Option<&str>) -> Result<Ws, String> {
    if let Ok(path) = page_socket(port).await {
        return Ws::connect(port, &path).await;
    }
    spawn_browser(first_url.unwrap_or("about:blank"))?;
    for _ in 0..40 {
        tokio::time::sleep(Duration::from_millis(250)).await;
        if let Ok(path) = page_socket(port).await {
            return Ws::connect(port, &path).await;
        }
    }
    Err("Jarvis's own browser window did not start".into())
}

// ---------------------------------------------------------------------------------------------------------------
// The tools.

/// What a browser tool did, with a screenshot of the window afterwards.
pub struct Outcome {
    pub said: String,
    pub png: Option<Vec<u8>>,
}

fn url_ok(url: &str) -> Option<String> {
    let url = if url.contains("://") { url.to_string() } else { format!("https://{url}") };
    let parsed = url::Url::parse(&url).ok()?;
    (matches!(parsed.scheme(), "http" | "https") && parsed.has_host()).then(|| parsed.to_string())
}

async fn screenshot(ws: &mut Ws) -> Result<Vec<u8>, String> {
    let shot = ws.call("Page.captureScreenshot", json!({"format": "png"})).await?;
    let data = shot["data"].as_str().ok_or("The browser sent no screenshot")?;
    base64::engine::general_purpose::STANDARD.decode(data).map_err(|e| e.to_string())
}

async fn eval(ws: &mut Ws, js: &str) -> Result<Value, String> {
    let r = ws
        .call("Runtime.evaluate", json!({"expression": js, "returnByValue": true, "awaitPromise": true}))
        .await?;
    if let Some(text) = r["exceptionDetails"]["exception"]["description"].as_str() {
        return Err(text.chars().take(300).collect());
    }
    Ok(r["result"]["value"].clone())
}

async fn viewport(ws: &mut Ws) -> Result<(f64, f64), String> {
    let v = eval(ws, "[window.innerWidth, window.innerHeight]").await?;
    match (v[0].as_f64(), v[1].as_f64()) {
        (Some(w), Some(h)) if w > 0.0 && h > 0.0 => Ok((w, h)),
        _ => Err("Could not read the size of the page".into()),
    }
}

async fn click_at(ws: &mut Ws, x: f64, y: f64) -> Result<(), String> {
    for (kind, buttons) in [("mouseMoved", 0), ("mousePressed", 1), ("mouseReleased", 0)] {
        ws.call(
            "Input.dispatchMouseEvent",
            json!({"type": kind, "x": x, "y": y, "button": "left", "buttons": buttons, "clickCount": 1}),
        )
        .await?;
    }
    Ok(())
}

/// The middle of an element, in page pixels, or None if it is not there.
async fn center_of(ws: &mut Ws, selector: &str) -> Result<Option<(f64, f64)>, String> {
    let js = format!(
        "(()=>{{const e=document.querySelector({});if(!e)return null;e.scrollIntoView({{block:'center'}});const r=e.getBoundingClientRect();return [r.left+r.width/2,r.top+r.height/2]}})()",
        Value::String(selector.into())
    );
    let v = eval(ws, &js).await?;
    Ok(match (v[0].as_f64(), v[1].as_f64()) {
        (Some(x), Some(y)) => Some((x, y)),
        _ => None,
    })
}

/// Run one browser tool. `args` is the JSON the brain sent.
pub async fn run(tool: &str, args: &Value) -> Result<Outcome, String> {
    run_on(PORT, tool, args).await
}

pub(crate) async fn run_on(port: u16, tool: &str, args: &Value) -> Result<Outcome, String> {
    let said = match tool {
        "browser_open" => {
            let raw = args["url"].as_str().unwrap_or_default();
            let url = url_ok(raw).ok_or("browser_open needs an http or https address")?;
            let mut ws = session(port, Some(&url)).await?;
            ws.call("Page.enable", json!({})).await?;
            let nav = ws.call("Page.navigate", json!({"url": url})).await?;
            if let Some(error) = nav["errorText"].as_str() {
                return Err(format!("The page did not load: {error}"));
            }
            wait_loaded(&mut ws).await;
            let title = eval(&mut ws, "document.title").await.ok().and_then(|v| v.as_str().map(String::from)).unwrap_or_default();
            return finish(ws, format!("Opened {url} (title: {title})")).await;
        }
        "browser_screenshot" => "Here is your browser window.".to_string(),
        "browser_scroll" => {
            let dy = args["dy"].as_f64().ok_or("browser_scroll needs a number dy")?;
            let mut ws = session(port, None).await?;
            eval(&mut ws, &format!("window.scrollBy({{top:{dy},behavior:'instant'}})")).await?;
            return finish(ws, format!("Scrolled {dy} pixels")).await;
        }
        "browser_click" => {
            let mut ws = session(port, None).await?;
            let (x, y, what) = if let Some(selector) = args["selector"].as_str() {
                let (x, y) = center_of(&mut ws, selector).await?.ok_or_else(|| format!("Nothing on the page matches {selector}"))?;
                (x, y, selector.to_string())
            } else {
                let (fx, fy) = (args["x"].as_f64(), args["y"].as_f64());
                let (Some(fx), Some(fy)) = (fx, fy) else {
                    return Err("browser_click needs x and y (0 to 1) or a selector".into());
                };
                if !(0.0..=1.0).contains(&fx) || !(0.0..=1.0).contains(&fy) {
                    return Err("x and y must be between 0 and 1".into());
                }
                let (w, h) = viewport(&mut ws).await?;
                (fx * w, fy * h, format!("{fx:.2},{fy:.2}"))
            };
            click_at(&mut ws, x, y).await?;
            tokio::time::sleep(Duration::from_millis(400)).await;
            return finish(ws, format!("Clicked {what}")).await;
        }
        "browser_type" => {
            let text = args["text"].as_str().ok_or("browser_type needs text")?;
            let mut ws = session(port, None).await?;
            if let Some(selector) = args["selector"].as_str() {
                let (x, y) = center_of(&mut ws, selector).await?.ok_or_else(|| format!("Nothing on the page matches {selector}"))?;
                click_at(&mut ws, x, y).await?;
            }
            ws.call("Input.insertText", json!({"text": text})).await?;
            return finish(ws, format!("Typed {} characters", text.chars().count())).await;
        }
        "browser_eval" => {
            let js = args["js"].as_str().ok_or("browser_eval needs js")?;
            let mut ws = session(port, None).await?;
            let value = eval(&mut ws, js).await?;
            let shown: String = value.to_string().chars().take(2000).collect();
            return finish(ws, format!("Result: {shown}")).await;
        }
        other => return Err(format!("Unknown browser tool {other}")),
    };
    let ws = session(port, None).await?;
    finish(ws, said).await
}

/// 1.6.24 idea 21 (Joel 20 Dec 2026 11:14pm: "I should be able to see a little label at the top saying what app it's in or
/// what tab it's in"): the page Jarvis's window is on, for the pill label.
static WHERE: std::sync::Mutex<String> = std::sync::Mutex::new(String::new());
/// Set when a long task starts in Jarvis's window: the first tool brings that window to the front once, so he sees it
/// start; after that he can minimise it or switch apps and it carries on (nothing here needs focus).
pub static SHOW_ONCE: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

pub fn last_where() -> String {
    WHERE.lock().unwrap_or_else(|e| e.into_inner()).clone()
}

/// "Chrome: <tab title> (site)" in at most 60 characters.
pub fn where_label(title: &str, host: &str) -> String {
    let title: String = title.trim().chars().take(40).collect();
    let host = host.trim().trim_start_matches("www.");
    match (title.is_empty(), host.is_empty()) {
        (true, true) => "Chrome".into(),
        (true, false) => format!("Chrome: {host}"),
        (false, true) => format!("Chrome: {title}"),
        (false, false) => format!("Chrome: {title} ({host})"),
    }
}

async fn finish(mut ws: Ws, said: String) -> Result<Outcome, String> {
    if SHOW_ONCE.swap(false, std::sync::atomic::Ordering::SeqCst) {
        let _ = ws.call("Page.bringToFront", json!({})).await;
    }
    if let Ok(v) = eval(&mut ws, "[document.title, location.hostname]").await {
        *WHERE.lock().unwrap_or_else(|e| e.into_inner()) =
            where_label(v[0].as_str().unwrap_or_default(), v[1].as_str().unwrap_or_default());
    }
    let png = screenshot(&mut ws).await.ok();
    Ok(Outcome { said, png })
}

async fn wait_loaded(ws: &mut Ws) {
    for _ in 0..40 {
        if matches!(eval(ws, "document.readyState").await, Ok(Value::String(s)) if s == "complete") {
            return;
        }
        tokio::time::sleep(Duration::from_millis(250)).await;
    }
}

/// Close Jarvis's own browser window when the person turns Follow me back on or quits (best effort).
pub async fn close() {
    if let Ok(mut ws) = session_existing(PORT).await {
        let _ = ws.call("Browser.close", json!({})).await;
    }
}

async fn session_existing(port: u16) -> Result<Ws, String> {
    let path = page_socket(port).await?;
    Ws::connect(port, &path).await
}

#[cfg(test)]
mod tests {
    use super::*;
    use tokio::net::TcpListener;

    #[test]
    fn where_label_is_short() {
        assert_eq!(where_label("Best accountants Sydney - Google Search", "www.google.com"), "Chrome: Best accountants Sydney - Google Search (google.com)");
        assert_eq!(where_label("", ""), "Chrome");
    }

    #[test]
    fn mode_note_names_every_tool_and_has_no_long_dashes() {
        for tool in TOOLS {
            assert!(MODE_NOTE.contains(tool), "{tool}");
        }
        assert!(!MODE_NOTE.contains('\u{2014}') && !MODE_NOTE.contains('\u{2013}'));
    }

    #[test]
    fn frames_are_masked_and_sized_per_rfc_6455() {
        let small = encode_frame(1, b"hi", [1, 2, 3, 4]);
        assert_eq!(small[0], 0x81);
        assert_eq!(small[1], 0x82);
        assert_eq!(&small[2..6], &[1, 2, 3, 4]);
        assert_eq!(small[6], b'h' ^ 1);
        assert_eq!(small[7], b'i' ^ 2);
        let medium = encode_frame(1, &[0u8; 300], [0; 4]);
        assert_eq!((medium[1], &medium[2..4]), (0xFE, &300u16.to_be_bytes()[..]));
        let large = encode_frame(1, &vec![0u8; 70_000], [0; 4]);
        assert_eq!((large[1], &large[2..10]), (0xFF, &70_000u64.to_be_bytes()[..]));
    }

    #[test]
    fn own_window_uses_its_own_profile_port_and_new_window() {
        let args = launch_args(std::path::Path::new("/p"), 9333, "https://a.test/");
        assert!(args.contains(&"--new-window".to_string()));
        assert!(args.contains(&"--remote-debugging-port=9333".to_string()));
        assert!(args.iter().any(|a| a.starts_with("--user-data-dir=") && a.ends_with("/p")));
        assert_eq!(args.last().unwrap(), "https://a.test/");
    }

    #[test]
    fn only_web_addresses_are_opened() {
        assert_eq!(url_ok("example.com").as_deref(), Some("https://example.com/"));
        assert!(url_ok("file:///c:/x").is_none());
        assert!(url_ok("javascript:alert(1)").is_none());
    }

    /// A fake Chrome: answers /json/list, upgrades to a websocket, and answers each CDP call. Records the calls.
    async fn fake_chrome() -> (u16, std::sync::Arc<std::sync::Mutex<Vec<(String, Value)>>>) {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = listener.local_addr().unwrap().port();
        let calls: std::sync::Arc<std::sync::Mutex<Vec<(String, Value)>>> = Default::default();
        let log = calls.clone();
        tokio::spawn(async move {
            loop {
                let (mut stream, _) = listener.accept().await.unwrap();
                let log = log.clone();
                tokio::spawn(async move {
                    let mut head = Vec::new();
                    let mut b = [0u8; 1];
                    while !head.ends_with(b"\r\n\r\n") {
                        stream.read_exact(&mut b).await.unwrap();
                        head.push(b[0]);
                    }
                    let head = String::from_utf8_lossy(&head).to_string();
                    if head.starts_with("GET /json/list") {
                        let body = json!([{"type":"page","webSocketDebuggerUrl":format!("ws://127.0.0.1:{port}/devtools/page/1")}]).to_string();
                        let reply = format!("HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}", body.len());
                        stream.write_all(reply.as_bytes()).await.unwrap();
                        return;
                    }
                    stream.write_all(b"HTTP/1.1 101 Switching Protocols\r\nUpgrade: websocket\r\nConnection: Upgrade\r\n\r\n").await.unwrap();
                    loop {
                        let mut h = [0u8; 2];
                        if stream.read_exact(&mut h).await.is_err() {
                            return;
                        }
                        let mut len = (h[1] & 0x7f) as usize;
                        if len == 126 {
                            let mut x = [0u8; 2];
                            stream.read_exact(&mut x).await.unwrap();
                            len = u16::from_be_bytes(x) as usize;
                        }
                        let mut mask = [0u8; 4];
                        stream.read_exact(&mut mask).await.unwrap();
                        let mut payload = vec![0u8; len];
                        stream.read_exact(&mut payload).await.unwrap();
                        payload.iter_mut().enumerate().for_each(|(i, b)| *b ^= mask[i % 4]);
                        let req: Value = serde_json::from_slice(&payload).unwrap();
                        let method = req["method"].as_str().unwrap().to_string();
                        log.lock().unwrap().push((method.clone(), req["params"].clone()));
                        let result = match method.as_str() {
                            "Runtime.evaluate" => {
                                let expr = req["params"]["expression"].as_str().unwrap();
                                let value = if expr.contains("innerWidth") {
                                    json!([1000, 500])
                                } else if expr.contains("readyState") {
                                    json!("complete")
                                } else {
                                    json!("Fake title")
                                };
                                json!({"result": {"value": value}})
                            }
                            "Page.captureScreenshot" => json!({"data": base64::engine::general_purpose::STANDARD.encode(b"PNGDATA")}),
                            "Page.navigate" => json!({"frameId": "f"}),
                            _ => json!({}),
                        };
                        // An event first, to prove it is skipped, then the reply (as a server frame, unmasked).
                        let event = json!({"method": "Page.frameNavigated", "params": {}}).to_string();
                        let reply = json!({"id": req["id"], "result": result}).to_string();
                        for text in [event, reply] {
                            let mut frame = vec![0x81];
                            if text.len() < 126 {
                                frame.push(text.len() as u8);
                            } else {
                                frame.push(126);
                                frame.extend((text.len() as u16).to_be_bytes());
                            }
                            frame.extend(text.as_bytes());
                            stream.write_all(&frame).await.unwrap();
                        }
                    }
                });
            }
        });
        (port, calls)
    }

    #[tokio::test]
    async fn open_click_scroll_and_screenshot_drive_the_page_over_cdp_without_the_desktop() {
        let (port, calls) = fake_chrome().await;
        let opened = run_on(port, "browser_open", &json!({"url": "example.com"})).await.unwrap();
        assert!(opened.said.contains("https://example.com/") && opened.said.contains("Fake title"));
        assert_eq!(opened.png.as_deref(), Some(&b"PNGDATA"[..]));
        let clicked = run_on(port, "browser_click", &json!({"x": 0.5, "y": 0.4})).await.unwrap();
        assert!(clicked.said.starts_with("Clicked"));
        run_on(port, "browser_scroll", &json!({"dy": 600})).await.unwrap();
        run_on(port, "browser_type", &json!({"text": "hi"})).await.unwrap();
        let shot = run_on(port, "browser_screenshot", &json!({})).await.unwrap();
        assert!(shot.png.is_some());
        let calls = calls.lock().unwrap();
        let navigate = calls.iter().find(|(m, _)| m == "Page.navigate").unwrap();
        assert_eq!(navigate.1["url"], "https://example.com/");
        let presses: Vec<_> = calls.iter().filter(|(m, p)| m == "Input.dispatchMouseEvent" && p["type"] == "mousePressed").collect();
        assert_eq!(presses.len(), 1);
        // Fractions become page pixels on the 1000 x 500 viewport.
        assert_eq!((presses[0].1["x"].as_f64(), presses[0].1["y"].as_f64()), (Some(500.0), Some(200.0)));
        assert!(calls.iter().any(|(m, p)| m == "Input.insertText" && p["text"] == "hi"));
        assert!(calls.iter().any(|(m, p)| m == "Runtime.evaluate" && p["expression"].as_str().unwrap().contains("scrollBy")));
        assert!(run_on(port, "browser_open", &json!({"url": "file:///c:/secret"})).await.is_err());
        assert!(run_on(port, "browser_click", &json!({"x": 3, "y": 0})).await.is_err());
    }
}
