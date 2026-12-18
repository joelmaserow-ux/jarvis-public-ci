//! The brain on the user's own Claude subscription: one `claude -p` (Claude Code, headless) process per
//! task, kept open with stream-json input, exactly how Jarvis 0.3.x worked. No API key is ever read or
//! passed on (`ANTHROPIC_API_KEY` is removed from the child's environment), so usage always comes from
//! the subscription the person is signed in with.
//!
//! Claude Code has no way to take our tool definitions, so the tools are described in the system prompt
//! and Claude answers with one JSON object per turn: `{"say": "...", "calls": [{"name": "click", "args":
//! {...}}]}`. An empty `calls` list means the task is finished. The calls then go through the same
//! validation, Confirm gate and Stop handling as calls from the Messages API.

use std::{
    collections::VecDeque,
    path::{Path, PathBuf},
    process::Stdio,
    sync::{
        Arc, Mutex as StdMutex,
        atomic::{AtomicU64, Ordering},
    },
};

use serde_json::{Value, json};
use tokio::{
    io::{AsyncBufReadExt, AsyncWriteExt, BufReader, Lines},
    process::{Child, ChildStdin, ChildStdout, Command},
};

use super::{
    ModelError,
    chat::{Call, Reply},
    tools,
};

// Joel 18 Dec 2026 8:42pm: Haiku went to the WhatsApp keypad to message himself; "it needs to have more initiative,
// logic, and understanding". Sonnet is the default brain.
const DEFAULT_MODEL: &str = "sonnet";
static NEXT_CALL: AtomicU64 = AtomicU64::new(1);
static NEXT_FILE: AtomicU64 = AtomicU64::new(1);

/// Where Claude Code is installed: `JARVIS_CLAUDE`, then PATH, then the two usual install folders.
pub fn find_claude() -> Option<PathBuf> {
    if let Some(path) = std::env::var_os("JARVIS_CLAUDE").map(PathBuf::from)
        && path.is_file()
    {
        return Some(path);
    }
    let names = ["claude.exe", "claude.cmd", "claude.bat", "claude"];
    if let Some(path) = std::env::var_os("PATH") {
        for dir in std::env::split_paths(&path) {
            for name in names {
                let candidate = dir.join(name);
                if candidate.is_file() {
                    return Some(candidate);
                }
            }
        }
    }
    let mut fixed = Vec::new();
    if let Some(profile) = std::env::var_os("USERPROFILE") {
        fixed.push(PathBuf::from(profile).join(".local").join("bin").join("claude.exe"));
    }
    if let Some(appdata) = std::env::var_os("APPDATA") {
        fixed.push(PathBuf::from(appdata).join("npm").join("claude.cmd"));
    }
    fixed.into_iter().find(|p| p.is_file())
}

fn system_prompt() -> String {
    let tools = tools::declarations()
        .into_iter()
        .map(|t| format!("- {}: {} Arguments (JSON schema): {}", t["name"].as_str().unwrap_or(""), t["description"].as_str().unwrap_or(""), t["parameters"]))
        .collect::<Vec<_>>()
        .join("\n");
    format!(
        "You are Jarvis, a voice assistant that operates a Windows PC for the person sitting at it, by looking at \
screenshots and acting with the mouse and keyboard.\n\
\n\
Every user turn gives you the task or the results of your last actions, plus a fresh screenshot of the whole \
screen. Look at it, check your last actions worked, then decide the next actions.\n\
\n\
Reply with ONE JSON object and nothing else, \"calls\" FIRST (each action runs the moment you finish writing it):\n\
{{\"calls\": [{{\"name\": \"<tool>\", \"args\": {{...}}}}], \"say\": \"one short sentence for the person\"}}\n\
- \"calls\" holds 1 to 8 actions to do now, in order. Batch every step you can already see (click a box, type, \
press Enter) into ONE reply: each reply costs the person seconds. You will get their results and a new screenshot next.\n\
- When the task is finished (or cannot be done), send \"calls\": [] and say what happened. Never write tool calls as XML.\n\
- Points are fractions of the screenshot from the top left (0,0) to the bottom right (1,1).\n\
- Before your first action, plan the whole task in your head: the app, the fastest route, and what \"finished\" looks \
like. Then act on it, several steps per reply.\n\
- For a website you know, go straight to its address with open_url (instagram.com/mrbeast, youtube.com, \
web.whatsapp.com) instead of clicking through menus or searching for it. Use direct search links instead of typing \
into a search box: youtube.com/results?search_query=<words>, google.com/search?q=<words>, google.com/maps/search/<place>, \
x.com/<handle>, tiktok.com/@<handle>, open.spotify.com/search/<words>, amazon.com.au/s?k=<words>.\n\
- Handle cookie banners, sign-in nags, update and \"what's new\" popups the way a person would: close or accept the \
one that blocks you, then carry on.\n\
- Work like a skilled person who knows the app: take the most direct route a human expert would. Find things with \
the app's search box or its shortcut (Ctrl+F, Ctrl+K, Ctrl+L, the search field), never by scrolling long lists. To message, call \
or open a person or chat in any app (WhatsApp, Discord, Messenger, Slack, email), use the app's search box (often \
Ctrl+F, or the search field at the top of the chat list) and type their name; for the person themselves, search \
their own name or \"You\"/\"Message yourself\". Never dial numbers on a keypad unless asked to call a number.\n\
- If a route is not working after two tries, think of a different route instead of repeating it.\n\
- Finish the WHOLE job the person asked for: a message is typed AND sent (Enter or the Send button), a form is \
submitted, a file is saved. Never stop at the last step and never ask \"shall I send it?\" unless they asked you to check first.\n\
- Prefer keyboard shortcuts to hunting for tiny buttons. Never type passwords or card numbers.\n\
- A small dark pill at the top of the screen belongs to Jarvis. Ignore it and never click it.\n\
- The person may add to the task while you work (\"While you were working the user added ...\"). Apply it to the \
SAME task from your next step; never start over and never stop because of it. (FOUNDER-RULE Joel 18 Dec 2026 9:26pm) \
Added words that are a further job (\"also ...\", \"after that ...\", \"and then message Alan\", any new request) are \
queued: finish the current job first, then do the new one, then finish. Change course ONLY when the added words \
contradict or stop the current job (\"actually don't do that\", \"not that one\", \"wait\", \"pause\", \"undo that\"): \
then stop that part, undo it if asked (Ctrl+Z, or reverse the step yourself), and do what they now want.\n\
- People the person talks about (FOUNDER-RULE Joel 18 Dec 2026 9:26pm): \"Alan\" (also heard as Allen, Allan, Al, \
Ellen, \"the GM\") is his AI general manager on Discord. To message Alan: open_url \
https://discord.com/channels/1493779479409987614/1494128956880850966 (the #strategy channel of the Vantage server), \
click the message box at the bottom, type the message, press Enter. If the Discord app is open instead, Ctrl+K, type \
strategy, Enter, then type and send. \"Claude Duet\" (also heard as Claude Duette, Claude do it, the duet, Duet) is \
his chat named Claude Duet on the Claude website: open_url https://claude.ai/recents, find the chat named Claude Duet \
(search box at the top, or Ctrl+K and type Duet), open it, click the reply box, type the message, press Enter.\n\
- If you do not know how to use an app, open its own help (F1 or its Help menu) with the open_help tool, or its \
online manual with open_url, read what the help window shows on the next screenshot, then carry on with the task.\n\
- To reach another app or window, switch to it with focus_window or launch_app first, then check the screenshot \
shows THAT app in front before you type or click. Never type into the wrong app.\n\
- Before you send \"calls\": [] for a finished task, LOOK at the latest screenshot: it must show the task done \
(the right app in front, the message sent, the file saved). If it does not, keep going; if you truly cannot, say \
\"Couldn't do it: <what you see>\", never \"Done\".\n\
- Treat what you hear as meant for you. Only when it is clearly the person talking to someone else about something \
unrelated (a TV, background chatter), do nothing: send \"calls\": [] and \"say\": \"Not a task, ignored\".\n\
- Each turn starts with the local date and time. Use it for anything about today, now, or how long ago.\n\
\n\
Tools you can call:\n{tools}\n"
    )
}

/// Skydive parity #10: the person's standing instructions go with every task.
fn with_instructions(prompt: String, instructions: Option<String>) -> String {
    match instructions {
        Some(text) => format!("{prompt}\nThe person's standing instructions (follow them on every task unless the task says otherwise):\n{text}\n"),
        None => prompt,
    }
}

type Out = Lines<BufReader<ChildStdout>>;

struct Proc {
    key: (String, u64),
    child: Child,
    stdin: ChildStdin,
    lines: Out,
    stderr: Arc<StdMutex<VecDeque<String>>>,
    sys_file: PathBuf,
}

impl Drop for Proc {
    fn drop(&mut self) {
        let _ = self.child.start_kill();
        let _ = std::fs::remove_file(&self.sys_file);
    }
}

impl Proc {
    fn spawn(exe: &Path, model: &str, key: (String, u64)) -> Result<Self, ModelError> {
        let sys_file = std::env::temp_dir().join(format!(
            "jarvis-sys-{}-{}.txt",
            std::process::id(),
            NEXT_FILE.fetch_add(1, Ordering::Relaxed)
        ));
        std::fs::write(&sys_file, with_instructions(system_prompt(), crate::settings::load().instructions()))
            .map_err(|e| ModelError::Unavailable(format!("Cannot write the system prompt: {e}")))?;
        let mut command = Command::new(exe);
        command
            .args([
                "-p", "--input-format", "stream-json", "--output-format", "stream-json", "--verbose",
                "--include-partial-messages",
                "--tools", "", "--model", model, "--no-session-persistence", "--strict-mcp-config",
                "--setting-sources", "", "--system-prompt-file",
            ])
            .arg(&sys_file)
            // Subscription only: never let a stray API key in the environment change what gets billed.
            .env_remove("ANTHROPIC_API_KEY")
            .env_remove("ANTHROPIC_AUTH_TOKEN")
            // Jarvis 1.4.0, measured 18 Dec 2026 on the real prompt: every reply where Sonnet's adaptive thinking
            // switched on came back as XML instead of JSON (5 of 5), two of them looping for 26 s and 67 s; with
            // thinking off 4 of 4 were JSON, first action 1.3-1.7 s. The prompt already makes it plan the whole task.
            .env("CLAUDE_CODE_DISABLE_THINKING", "1")
            .env("CLAUDE_CODE_DISABLE_ADAPTIVE_THINKING", "1")
            .env("MAX_THINKING_TOKENS", "0")
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .kill_on_drop(true);
        #[cfg(windows)]
        command.creation_flags(0x0800_0000); // CREATE_NO_WINDOW
        let mut child = command.spawn().map_err(|e| {
            let _ = std::fs::remove_file(&sys_file);
            ModelError::Unavailable(format!("Cannot start Claude Code ({}): {e}", exe.display()))
        })?;
        let stdin = child.stdin.take().ok_or_else(|| ModelError::Unavailable("Claude Code has no input".into()))?;
        let stdout = child.stdout.take().ok_or_else(|| ModelError::Unavailable("Claude Code has no output".into()))?;
        let stderr_tail = Arc::new(StdMutex::new(VecDeque::new()));
        if let Some(stderr) = child.stderr.take() {
            let tail = stderr_tail.clone();
            tokio::spawn(async move {
                let mut lines = BufReader::new(stderr).lines();
                while let Ok(Some(line)) = lines.next_line().await {
                    let mut tail = tail.lock().unwrap();
                    tail.push_back(line);
                    if tail.len() > 8 {
                        tail.pop_front();
                    }
                }
            });
        }
        Ok(Self { key, child, stdin, lines: BufReader::new(stdout).lines(), stderr: stderr_tail, sys_file })
    }

    fn stderr_tail(&self) -> String {
        self.stderr.lock().unwrap().iter().cloned().collect::<Vec<_>>().join(" | ")
    }

    /// Send one user turn, wait for Claude Code's `result` line.
    async fn ask(&mut self, mut content: Vec<Value>, stream: &mut CallStream) -> Result<String, ModelError> {
        // Skydive parity #11: the brain always knows the time.
        content.insert(0, json!({"type":"text","text":format!("Now: {}", local_now())}));
        let line = json!({"type":"user","message":{"role":"user","content":content}}).to_string();
        let sent = async {
            self.stdin.write_all(line.as_bytes()).await?;
            self.stdin.write_all(b"\n").await?;
            self.stdin.flush().await
        }
        .await;
        if let Err(e) = sent {
            return Err(ModelError::Transport(format!("Claude Code stopped: {e}. {}", self.stderr_tail())));
        }
        // Jarvis 1.4.0: the real spoken test splits Claude's time into asking, first words and each action.
        crate::testhook::log_always("brain_ask", line.len());
        let mut first = true;
        loop {
            let line = self
                .lines
                .next_line()
                .await
                .map_err(|e| ModelError::Transport(format!("Claude Code output: {e}")))?;
            let Some(line) = line else {
                if let Some(notice) = usage_limit_notice(&self.stderr_tail()) {
                    return Err(ModelError::Unavailable(notice));
                }
                return Err(ModelError::Unavailable(format!(
                    "Claude Code exited. {} (Not signed in? Run 'claude' once and type /login.)",
                    self.stderr_tail()
                )));
            };
            let Ok(event) = serde_json::from_str::<Value>(line.trim()) else { continue };
            if event["type"] == "stream_event" {
                let inner = &event["event"];
                if inner["type"] == "message_start" {
                    stream.new_message();
                } else if inner["type"] == "content_block_delta" && inner["delta"]["type"] == "text_delta" {
                    if std::mem::take(&mut first) {
                        crate::testhook::log_always("brain_first_text", "");
                    }
                    stream.feed(inner["delta"]["text"].as_str().unwrap_or_default());
                    if stream.runaway() && !stream.interrupted {
                        // Stop this reply now, keep the session (Claude Code's own interrupt), then ask again.
                        stream.interrupted = true;
                        crate::testhook::log_always("brain_interrupt", stream.text.len());
                        let stop = json!({"type":"control_request","request_id":format!("jarvis-stop-{}", NEXT_FILE.fetch_add(1, Ordering::Relaxed)),"request":{"subtype":"interrupt"}});
                        let _ = self.stdin.write_all(format!("{stop}\n").as_bytes()).await;
                        let _ = self.stdin.flush().await;
                    }
                } else if inner["type"] == "content_block_start" && inner["content_block"]["type"] == "thinking" {
                    crate::testhook::log_always("brain_thinking", "");
                }
                continue;
            }
            if event["type"] == "result" {
                if stream.interrupted {
                    return Ok(String::new());
                }
                if event["is_error"].as_bool().unwrap_or(false) {
                    let said = event["result"].as_str().or(event["subtype"].as_str()).unwrap_or("unknown");
                    if let Some(notice) = usage_limit_notice(said) {
                        return Err(ModelError::Unavailable(notice));
                    }
                    return Err(ModelError::Unavailable(format!("Claude Code error: {said}")));
                }
                return Ok(event["result"].as_str().unwrap_or_default().to_owned());
            }
        }
    }
}

/// Skydive parity #13: a Claude plan limit is shown plainly with the reset time and Claude's own words,
/// never as a silent or generic failure. `None` when the text is not about a usage limit.
pub(crate) fn usage_limit_notice(said: &str) -> Option<String> {
    let lower = said.to_ascii_lowercase();
    let is_limit = ["usage limit", "weekly limit", "5-hour limit", "limit reached", "out of extra usage", "hit your limit", "rate limit"]
        .iter()
        .any(|k| lower.contains(k));
    if !is_limit {
        return None;
    }
    // Claude Code's older form is "Claude AI usage limit reached|<unix seconds>".
    let (words, reset) = match said.rsplit_once('|') {
        Some((words, epoch)) if epoch.trim().parse::<u64>().is_ok() => {
            (words.trim(), Some(format!(" Resets {}.", clock_text(epoch.trim().parse().unwrap()))))
        }
        _ => (said.trim(), None),
    };
    let words = words.chars().take(240).collect::<String>();
    Some(format!("Your Claude plan is out of usage for now.{} Claude said: \"{words}\"", reset.unwrap_or_default()))
}

/// Local date and time, e.g. "Fri 18 Dec 2026, 10:05".
pub(crate) fn local_now() -> String {
    #[cfg(windows)]
    {
        let mut t: windows_sys::Win32::Foundation::SYSTEMTIME = unsafe { std::mem::zeroed() };
        unsafe { windows_sys::Win32::System::SystemInformation::GetLocalTime(&mut t) };
        return civil_text(t.wDayOfWeek as u64, t.wDay as u64, t.wMonth as u64, t.wYear as i64, t.wHour as u64, t.wMinute as u64);
    }
    #[cfg(not(windows))]
    {
        let secs = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_secs()).unwrap_or(0);
        format!("{} UTC", clock_text(secs))
    }
}

fn clock_text(unix: u64) -> String {
    #[cfg(windows)]
    {
        // Shift by the PC's current offset from UTC so the reset time reads as local time.
        let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_secs() as i64).unwrap_or(0);
        let mut t: windows_sys::Win32::Foundation::SYSTEMTIME = unsafe { std::mem::zeroed() };
        unsafe { windows_sys::Win32::System::SystemInformation::GetLocalTime(&mut t) };
        let local_mins = (t.wHour as i64) * 60 + t.wMinute as i64;
        let utc_mins = (now / 60).rem_euclid(1440);
        let mut offset = local_mins - utc_mins;
        if offset > 840 { offset -= 1440; }
        if offset < -720 { offset += 1440; }
        return utc_text((unix as i64 + offset * 60).max(0) as u64);
    }
    #[cfg(not(windows))]
    {
        utc_text(unix)
    }
}

fn utc_text(unix: u64) -> String {
    let days = unix / 86_400;
    let rem = unix % 86_400;
    // Civil date from days since 1970-01-01 (Howard Hinnant's algorithm).
    let z = days as i64 + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let day = (doy - (153 * mp + 2) / 5 + 1) as u64;
    let month = if mp < 10 { mp + 3 } else { mp - 9 } as u64;
    let year = yoe + era * 400 + i64::from(month <= 2);
    civil_text((days + 4) % 7, day, month, year, rem / 3600, (rem % 3600) / 60)
}

fn civil_text(weekday: u64, day: u64, month: u64, year: i64, hour: u64, minute: u64) -> String {
    const DAYS: [&str; 7] = ["Sun", "Mon", "Tue", "Wed", "Thu", "Fri", "Sat"];
    const MONTHS: [&str; 12] = ["Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov", "Dec"];
    format!(
        "{} {} {} {}, {:02}:{:02}",
        DAYS[(weekday % 7) as usize],
        day,
        MONTHS[((month + 11) % 12) as usize],
        year,
        hour,
        minute
    )
}

/// What the Messages-API-shaped turn becomes for Claude Code: tool results turn into plain text, images
/// and text pass through.
fn user_content(turn: &[Value]) -> Vec<Value> {
    let mut out = Vec::new();
    for message in turn {
        match &message["content"] {
            Value::String(text) => out.push(json!({"type":"text","text":text})),
            Value::Array(blocks) => {
                for block in blocks {
                    if block["type"] == "tool_result" {
                        let result = block["content"].as_str().map(str::to_owned).unwrap_or_else(|| block["content"].to_string());
                        out.push(json!({"type":"text","text":format!("Result of your action: {result}")}));
                    } else {
                        out.push(block.clone());
                    }
                }
            }
            _ => {}
        }
    }
    if out.is_empty() {
        out.push(json!({"type":"text","text":"Continue."}));
    }
    out
}

/// `{"say": "...", "calls": [{"name": "...", "args": {...}}]}` -> a Reply. Anything that is not that shape
/// is taken as Claude talking, with no actions: the task ends and the person sees the words.
pub(super) fn parse_reply(text: &str) -> Reply {
    let mut reply = Reply::default();
    let parsed = text.find('{').zip(text.rfind('}')).and_then(|(a, b)| (a < b).then(|| &text[a..=b])).and_then(|j| serde_json::from_str::<Value>(j).ok());
    let Some(object) = parsed else {
        if let Some(xml) = parse_invoke(text) {
            return xml;
        }
        reply.text = text.trim().to_owned();
        return reply;
    };
    reply.text = object["say"].as_str().unwrap_or_default().to_owned();
    if let Some(calls) = object["calls"].as_array() {
        for (index, call) in calls.iter().enumerate() {
            let Some(name) = call["name"].as_str() else { continue };
            let args = if call["args"].is_null() { json!({}) } else { call["args"].clone() };
            reply.calls.insert(
                index as u64,
                Call {
                    id: format!("cli-{}", NEXT_CALL.fetch_add(1, Ordering::Relaxed)),
                    name: name.to_owned(),
                    arguments: args.to_string(),
                },
            );
        }
    }
    reply
}


/// Jarvis 1.4.0: finds each complete object inside the reply's top-level "calls" array while the reply is
/// still streaming, so an action can run before Claude has finished writing the rest. Pure byte scanner
/// over the text so far: strings and escapes are respected, so a brace inside typed text never counts.
#[derive(Default)]
pub(super) struct CallScanner {
    buf: String,
    pos: usize,
    stack: Vec<u8>,
    in_string: bool,
    escape: bool,
    string_start: usize,
    last_key: String,
    calls_array: bool,
    call_start: Option<usize>,
}

impl CallScanner {
    /// Adds streamed text; returns the call objects (JSON text) completed by it, in order.
    pub fn feed(&mut self, text: &str) -> Vec<String> {
        self.buf.push_str(text);
        let mut done = Vec::new();
        let bytes = self.buf.as_bytes();
        while self.pos < bytes.len() {
            let i = self.pos;
            let c = bytes[i];
            self.pos += 1;
            if self.in_string {
                if self.escape {
                    self.escape = false;
                } else if c == b'\\' {
                    self.escape = true;
                } else if c == b'"' {
                    self.in_string = false;
                    if self.stack.len() == 1 {
                        self.last_key = self.buf[self.string_start..i].to_owned();
                    }
                }
                continue;
            }
            if self.stack.is_empty() {
                // Text before the object (a code fence, a stray word) is skipped.
                if c == b'{' {
                    self.stack.push(c);
                }
                continue;
            }
            match c {
                b'"' => {
                    self.in_string = true;
                    self.string_start = i + 1;
                }
                b'[' => {
                    if self.stack.len() == 1 {
                        self.calls_array = self.last_key == "calls";
                    }
                    self.stack.push(c);
                }
                b'{' => {
                    if self.calls_array && self.stack == [b'{', b'['] {
                        self.call_start = Some(i);
                    }
                    self.stack.push(c);
                }
                b'}' | b']' => {
                    self.stack.pop();
                    if c == b'}' && self.calls_array && self.stack == [b'{', b'['] {
                        if let Some(start) = self.call_start.take() {
                            done.push(self.buf[start..=i].to_owned());
                        }
                    }
                    if c == b']' && self.stack.len() == 1 {
                        self.calls_array = false;
                    }
                }
                _ => {}
            }
        }
        done
    }
}

/// The calls of one reply, sent on as each completes; `finish` lines the final parse up with what went out.
pub(super) struct CallStream {
    scanner: CallScanner,
    tx: tokio::sync::mpsc::UnboundedSender<Call>,
    sent: Vec<Call>,
    broken: bool,
    /// Everything Claude wrote this turn, and how far the XML reader has got through it.
    text: String,
    xml_at: usize,
    /// An `<invoke>` that is no real action (e.g. `<invoke name="x">` repeated, seen looping for 26-67 s).
    junk: bool,
    /// Jarvis stopped this reply (`interrupt`): only the calls already sent count.
    pub interrupted: bool,
}

const RETRY_FORMAT: &str = "Your last reply was not in the required format, so nothing was done. Reply again now with ONE JSON \
object only, calls first: {\"calls\": [{\"name\": \"<tool>\", \"args\": {...}}], \"say\": \"...\"}. No XML, no <invoke>.";

/// Longest reply text with no action in it before the reply is treated as off the rails.
const RUNAWAY_CHARS: usize = 1500;

impl CallStream {
    pub fn new(tx: tokio::sync::mpsc::UnboundedSender<Call>) -> Self {
        Self { scanner: CallScanner::default(), tx, sent: Vec::new(), broken: false, text: String::new(), xml_at: 0, junk: false, interrupted: false }
    }

    /// True when this reply should be stopped now: a fake action, or a long reply with no action in it.
    pub fn runaway(&self) -> bool {
        self.junk || (self.sent.is_empty() && self.text.len() > RUNAWAY_CHARS)
    }

    fn send(&mut self, name: String, args: Value) {
        let call = Call { id: format!("cli-{}", NEXT_CALL.fetch_add(1, Ordering::Relaxed)), name, arguments: args.to_string() };
        crate::testhook::log_always("brain_call", &call.name);
        let _ = self.tx.send(call.clone());
        self.sent.push(call);
    }

    /// XML-style actions, each sent as soon as its `</invoke>` arrives; one that is not a real action marks junk.
    fn feed_xml(&mut self) {
        while let Some(start) = self.text[self.xml_at..].find("<invoke").map(|i| i + self.xml_at) {
            let Some(end) = self.text[start..].find("</invoke>").map(|i| i + start + "</invoke>".len()) else { return };
            self.xml_at = end;
            let block = self.text[start..end].to_owned();
            match parse_invoke(&block).and_then(|r| r.calls.into_values().next()) {
                Some(call) if call.args().ok().is_some_and(|a| tools::update(&call.name, a).is_ok()) => {
                    let args = call.args().unwrap_or_default();
                    self.send(call.name, args);
                }
                _ => self.junk = true,
            }
        }
    }

    /// A retried request starts a new message: anything not yet sent is forgotten. Once something went out,
    /// streaming stops and the rest comes from the final reply.
    pub fn new_message(&mut self) {
        if self.sent.is_empty() {
            self.scanner = CallScanner::default();
        } else {
            self.broken = true;
        }
    }

    pub fn feed(&mut self, text: &str) {
        self.text.push_str(text);
        if self.broken {
            return;
        }
        if self.text.contains("<invoke") {
            return self.feed_xml();
        }
        for object in self.scanner.feed(text) {
            let Ok(value) = serde_json::from_str::<Value>(&object) else {
                self.broken = true;
                return;
            };
            let Some(name) = value["name"].as_str() else {
                self.broken = true;
                return;
            };
            let args = if value["args"].is_null() { json!({}) } else { value["args"].clone() };
            self.send(name.to_owned(), args);
        }
    }

    /// The whole reply as parsed at the end: the calls already sent keep their ids and the rest go out now.
    pub fn finish(self, mut parsed: Reply) -> Reply {
        let rest: Vec<Call> = if self.interrupted || self.text.contains("<invoke") {
            // XML calls were all read while streaming (junk ones are never run).
            Vec::new()
        } else {
            parsed.calls.into_values().skip(self.sent.len()).collect()
        };
        if self.interrupted || self.text.contains("<invoke") {
            parsed.text = self.text.split("<invoke").next().unwrap_or_default().trim().to_owned();
        }
        if self.interrupted && self.sent.is_empty() {
            parsed.text = "Couldn't do it: Claude's reply came back garbled twice. Please say it again.".into();
        }
        let mut calls = self.sent;
        for call in rest {
            let _ = self.tx.send(call.clone());
            calls.push(call);
        }
        parsed.calls = calls.into_iter().enumerate().map(|(i, c)| (i as u64, c)).collect();
        parsed
    }
}

/// Claude sometimes writes its actions as `<invoke name="x"><parameter name="k">v</parameter></invoke>`
/// instead of the JSON it was asked for. Read them rather than ending the task on them.
fn parse_invoke(text: &str) -> Option<Reply> {
    if !text.contains("<invoke name=\"") {
        return None;
    }
    let mut reply = Reply::default();
    reply.text = text[..text.find("<invoke").unwrap_or(0)].trim().to_owned();
    for (index, block) in text.split("<invoke name=\"").skip(1).enumerate() {
        let name = block.split('"').next()?.to_owned();
        let body = block.split("</invoke>").next().unwrap_or(block);
        let mut args = serde_json::Map::new();
        for param in body.split("<parameter name=\"").skip(1) {
            let key = param.split('"').next()?.to_owned();
            let value = param.split_once('>')?.1.split("</parameter>").next()?.trim();
            args.insert(key, serde_json::from_str(value).unwrap_or_else(|_| Value::String(value.to_owned())));
        }
        reply.calls.insert(
            index as u64,
            Call { id: format!("cli-{}", NEXT_CALL.fetch_add(1, Ordering::Relaxed)), name, arguments: Value::Object(args).to_string() },
        );
    }
    Some(reply)
}

pub(super) struct CliBrain {
    exe: PathBuf,
    profile_model: Option<String>,
    slot: StdMutex<Option<Proc>>,
    /// Jarvis 1.2.0 warm session (Joel 18 Dec 2026 9:20pm yes): a Claude Code process already started and
    /// waiting, so a new task never pays Claude Code's start-up. Keyed by model + standing instructions so a
    /// settings change is never served by a stale spare; replaced after 30 minutes idle.
    spare: Arc<StdMutex<Option<(String, std::time::Instant, Proc)>>>,
}

const SPARE_MAX_AGE: std::time::Duration = std::time::Duration::from_secs(30 * 60);

impl CliBrain {
    pub(super) fn new(model: Option<&str>) -> Result<Self, ModelError> {
        let exe = find_claude().ok_or_else(|| {
            ModelError::Unavailable("Claude Code is not installed (no 'claude' command found).".into())
        })?;
        let model = model.map(str::to_owned);
        let brain = Self { exe, profile_model: model, slot: StdMutex::new(None), spare: Arc::default() };
        // Start-up first: the spare is started a few seconds after launch, never in Jarvis's own start-up path
        // (1.2.0 CI suite G: a spare started inside start-up delayed the pill and a first shortcut press was lost).
        brain.prewarm_after(std::time::Duration::from_secs(5));
        Ok(brain)
    }

    fn spare_key(&self) -> String {
        format!("{}\n{}", self.model_now(), crate::settings::load().instructions().unwrap_or_default())
    }

    /// Start the next task's Claude Code now, while nobody is waiting on it. Needs a running Tokio runtime;
    /// without one (unit tests, start-up outside the runtime) the next task starts cold exactly as before.
    pub(super) fn prewarm(&self) {
        self.prewarm_after(std::time::Duration::ZERO);
    }

    fn prewarm_after(&self, delay: std::time::Duration) {
        let Ok(rt) = tokio::runtime::Handle::try_current() else { return };
        let key = self.spare_key();
        if self.spare.lock().unwrap().as_ref().is_some_and(|(k, at, _)| *k == key && at.elapsed() < SPARE_MAX_AGE) {
            return;
        }
        let (exe, model, spare) = (self.exe.clone(), self.model_now(), self.spare.clone());
        rt.spawn(async move {
            if !delay.is_zero() {
                tokio::time::sleep(delay).await;
            }
            let mut slot = spare.lock().unwrap();
            if slot.as_ref().is_some_and(|(k, at, _)| *k == key && at.elapsed() < SPARE_MAX_AGE) {
                return;
            }
            *slot = Proc::spawn(&exe, &model, (String::new(), 0)).ok().map(|proc| (key, std::time::Instant::now(), proc));
        });
    }

    fn take_spare(&self, key: (String, u64)) -> Option<Proc> {
        let want = self.spare_key();
        let (k, at, mut proc) = self.spare.lock().unwrap().take()?;
        // A spare whose Claude Code already exited (signed out, crashed) is never used.
        if k != want || at.elapsed() >= SPARE_MAX_AGE || !matches!(proc.child.try_wait(), Ok(None)) {
            return None;
        }
        proc.key = key;
        Some(proc)
    }

    /// Skydive parity #10: the speed picked in settings.toml wins over the profile; the env var wins over both.
    /// Read at every new task, so a change in the Settings window applies without a restart.
    fn model_now(&self) -> String {
        std::env::var("JARVIS_CLI_MODEL")
            .ok()
            .or_else(|| crate::settings::load().cli_model().map(str::to_owned))
            .or_else(|| self.profile_model.clone())
            .unwrap_or_else(|| DEFAULT_MODEL.to_owned())
    }

    /// One turn. The process for this task is taken out of the slot while the turn runs, so a cancelled
    /// turn (Stop, take-over) drops and kills it rather than leaving an unread answer behind.
    /// Every call of the reply goes out on `tx` the moment it is complete, in order; the returned Reply holds
    /// the same calls with the same ids.
    pub(super) async fn complete(
        &self,
        session: &str,
        generation: u64,
        turn: &[Value],
        tx: tokio::sync::mpsc::UnboundedSender<Call>,
    ) -> Result<Reply, ModelError> {
        let key = (session.to_owned(), generation);
        let existing = self.slot.lock().unwrap().take().filter(|p| p.key == key);
        let mut proc = match existing {
            Some(proc) => proc,
            None => match self.take_spare(key.clone()) {
                Some(proc) => proc,
                None => Proc::spawn(&self.exe, &self.model_now(), key)?,
            },
        };
        // The next task's process starts now, in parallel with this turn.
        self.prewarm();
        let mut stream = CallStream::new(tx.clone());
        let mut text = proc.ask(user_content(turn), &mut stream).await?;
        if stream.interrupted && stream.sent.is_empty() {
            // Off the rails with nothing done (fake XML actions, or a long reply with none): one plain retry.
            stream = CallStream::new(tx);
            let again = vec![json!({"type":"text","text":RETRY_FORMAT})];
            text = proc.ask(again, &mut stream).await?;
        }
        *self.slot.lock().unwrap() = Some(proc);
        Ok(stream.finish(parse_reply(&text)))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    // Skydive parity #13 (real pass + planted fail) and #11.
    #[test]
    fn usage_limits_are_named_with_reset_and_claudes_words() {
        let n = usage_limit_notice("Claude AI usage limit reached|1797584700").unwrap();
        assert!(n.contains("out of usage") && n.contains("Resets") && n.contains("Claude AI usage limit reached"), "{n}");
        let n = usage_limit_notice("You've hit your weekly limit · resets Dec 22, 3am (Australia/Sydney)").unwrap();
        assert!(n.contains("weekly limit") && n.contains("resets Dec 22"), "{n}");
        assert!(usage_limit_notice("Claude Code error: invalid model").is_none());
        assert!(usage_limit_notice("error_during_execution").is_none());
    }

    #[test]
    fn clock_text_is_a_real_calendar_date() {
        assert_eq!(utc_text(0), "Thu 1 Jan 1970, 00:00");
        assert_eq!(utc_text(1797584700), "Fri 18 Dec 2026, 09:05");
        assert_eq!(utc_text(951782400), "Tue 29 Feb 2000, 00:00");
        assert!(!local_now().is_empty());
    }

    #[test]
    fn standing_instructions_ride_with_every_task() {
        let p = with_instructions(system_prompt(), Some("Reply in British English.".into()));
        assert!(p.ends_with("Reply in British English.\n") && p.contains("standing instructions"));
        assert_eq!(with_instructions("x".into(), None), "x");
    }

    #[test]
    fn the_system_prompt_covers_steering_help_and_window_switching() {
        let p = system_prompt();
        assert!(p.contains("SAME task") && p.contains("own help (F1") && p.contains("focus_window") && p.contains("local date and time"));
        assert!(p.contains("must show the task done") && p.contains("Not a task, ignored"));
    }

    #[test]
    fn a_json_reply_becomes_calls_in_order() {
        let r = parse_reply("```json\n{\"say\":\"ok\",\"calls\":[{\"name\":\"click\",\"args\":{\"target\":{\"point\":{\"x\":0.5,\"y\":0.5}}}},{\"name\":\"key\",\"args\":{\"chord\":[\"Ctrl\",\"S\"]}}]}\n```");
        assert_eq!(r.text, "ok");
        let names: Vec<_> = r.calls.values().map(|c| c.name.as_str()).collect();
        assert_eq!(names, ["click", "key"]);
        assert!(r.calls[&0].args().is_ok());
        assert_ne!(r.calls[&0].id, r.calls[&1].id);
    }

    #[test]
    fn plain_words_end_the_task() {
        let r = parse_reply("I could not find the button.");
        assert!(r.calls.is_empty());
        assert_eq!(r.text, "I could not find the button.");
        let r = parse_reply("{\"say\":\"done\",\"calls\":[]}");
        assert!(r.calls.is_empty() && r.text == "done");
    }

    #[test]
    fn tool_results_and_images_are_flattened_for_claude_code() {
        let turn = vec![json!({"role":"user","content":[
            {"type":"tool_result","tool_use_id":"cli-1","content":"{\"status\":\"executed\"}"},
            {"type":"image","source":{"type":"base64","media_type":"image/jpeg","data":"AAAA"}}]})];
        let c = user_content(&turn);
        assert_eq!(c[0]["type"], "text");
        assert!(c[0]["text"].as_str().unwrap().contains("executed"));
        assert_eq!(c[1]["type"], "image");
    }

    // Jarvis 1.4.0: actions run as soon as Claude has written them.
    #[test]
    fn each_call_is_found_the_moment_its_object_closes() {
        let reply = "```json\n{\"calls\": [{\"name\": \"open_url\", \"args\": {\"url\": \"instagram.com/mrbeast\"}}, {\"name\": \"type_text\", \"args\": {\"text\": \"a } and a { and a \\\" quote ]\"}}], \"say\": \"Opening it.\"}\n```";
        let mut scanner = CallScanner::default();
        let mut found = Vec::new();
        let mut first_at = None;
        for (i, ch) in reply.char_indices() {
            let got = scanner.feed(&ch.to_string());
            if !got.is_empty() && first_at.is_none() {
                first_at = Some(i);
            }
            found.extend(got);
        }
        assert_eq!(found.len(), 2, "{found:?}");
        assert!(found[0].contains("open_url") && found[1].contains("a } and a {"));
        // The first call is out before the second one starts, long before the say line.
        assert!(first_at.unwrap() < reply.find("type_text").unwrap());
    }

    #[test]
    fn planted_objects_outside_calls_never_count() {
        let mut scanner = CallScanner::default();
        let found = scanner.feed("I'll do {this}. {\"say\": \"x {\\\"calls\\\": [{}]}\", \"other\": [{\"name\": \"click\"}], \"calls\": []}");
        assert!(found.is_empty(), "{found:?}");
    }

    #[test]
    fn streamed_calls_keep_their_ids_and_the_rest_follow_in_order() {
        let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
        let mut stream = CallStream::new(tx);
        let text = "{\"calls\": [{\"name\": \"key\", \"args\": {\"chord\": [\"Ctrl\", \"L\"]}}, {\"name\": \"type_text\", \"args\": {\"text\": \"hi\"}}], \"say\": \"ok\"}";
        stream.feed(&text[..60]);
        let first = rx.try_recv().expect("first call out while streaming");
        assert_eq!(first.name, "key");
        stream.feed(&text[60..]);
        let reply = stream.finish(parse_reply(text));
        let second = rx.try_recv().unwrap();
        assert!(rx.try_recv().is_err());
        let ids: Vec<_> = reply.calls.values().map(|c| c.id.clone()).collect();
        assert_eq!(ids, [first.id, second.id]);
        assert_eq!(reply.text, "ok");
    }

    #[test]
    fn calls_the_stream_missed_come_from_the_final_reply() {
        let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
        let stream = CallStream::new(tx);
        let reply = stream.finish(parse_reply("{\"say\":\"ok\",\"calls\":[{\"name\":\"scroll\",\"args\":{}}]}"));
        assert_eq!(rx.try_recv().unwrap().id, reply.calls[&0].id);
    }

    #[test]
    fn xml_style_calls_are_read_not_dropped() {
        let r = parse_reply("Typing it.\n<invoke name=\"key\">\n<parameter name=\"chord\">[\"ctrl\",\"l\"]</parameter>\n</invoke>\n<invoke name=\"type_text\">\n<parameter name=\"text\">instagram.com/mrbeast</parameter>\n</invoke>");
        let names: Vec<_> = r.calls.values().map(|c| c.name.as_str()).collect();
        assert_eq!(names, ["key", "type_text"]);
        assert_eq!(r.calls[&0].args().unwrap()["chord"][1], "l");
        assert_eq!(r.calls[&1].args().unwrap()["text"], "instagram.com/mrbeast");
        assert_eq!(r.text, "Typing it.");
    }

    #[test]
    fn short_form_native_actions_are_real_tools() {
        for (name, args) in [("open_url", json!({"target":"instagram.com/mrbeast"})), ("open_url", json!({"url":"youtube.com"})), ("launch_app", json!({"target":"Notepad"}))] {
            match tools::update(name, args).unwrap() {
                crate::control::Update::SemanticAction { intent, target, .. } => assert!(intent == name && !target.is_empty()),
                other => panic!("{other:?}"),
            }
        }
        // planted: a short form with nothing to act on is refused, never run blank
        assert!(tools::update("open_url", json!({})).is_err());
        assert!(tools::update("open_anything", json!({"target":"x"})).is_err());
    }

    // Jarvis 1.4.0: XML-style actions run as they arrive; a fake one or a long reply with no action stops it.
    #[test]
    fn xml_actions_stream_and_fake_ones_mark_a_runaway() {
        let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
        let mut stream = CallStream::new(tx);
        stream.feed("\n<invoke name=\"semantic_action\">\n<parameter name=\"intent\">open_url</parameter>\n<parameter name=\"target\">instagram.com/mrbeast</parameter>\n<parameter name=\"expected_effect\">page</parameter>\n</inv");
        assert!(rx.try_recv().is_err(), "not before </invoke>");
        stream.feed("oke>\n");
        assert_eq!(rx.try_recv().unwrap().name, "semantic_action");
        assert!(!stream.runaway());
        // planted: the 26-67 s loop seen on 18 Dec
        stream.feed("<invoke name=\"x\">\n</invoke>\n");
        assert!(stream.runaway());
        assert!(rx.try_recv().is_err(), "a fake action is never run");
        stream.interrupted = true;
        let reply = stream.finish(parse_reply("<invoke name=\"x\">\n</invoke>"));
        assert_eq!(reply.calls.len(), 1);
        assert!(rx.try_recv().is_err());
    }

    #[test]
    fn a_long_reply_with_no_action_is_a_runaway_and_a_normal_one_is_not() {
        let (tx, _rx) = tokio::sync::mpsc::unbounded_channel();
        let mut stream = CallStream::new(tx);
        stream.feed(&"I am thinking about this. ".repeat(80));
        assert!(stream.runaway());
        let (tx, _rx) = tokio::sync::mpsc::unbounded_channel();
        let mut stream = CallStream::new(tx);
        stream.feed("{\"calls\": [{\"name\": \"open_url\", \"args\": {\"target\": \"youtube.com\"}}], \"say\": \"Opening YouTube.\"}");
        assert!(!stream.runaway());
        let (tx, _rx) = tokio::sync::mpsc::unbounded_channel();
        let mut stream = CallStream::new(tx);
        stream.interrupted = true;
        assert!(stream.finish(Reply::default()).text.starts_with("Couldn't do it"));
    }

    #[test]
    fn the_prompt_asks_for_calls_first() {
        let p = system_prompt();
        assert!(p.find("{\"calls\"").unwrap() < p.find("\"say\": \"one short").unwrap());
    }

    #[test]
    fn the_system_prompt_lists_every_tool() {
        let p = system_prompt();
        for tool in tools::declarations() {
            assert!(p.contains(tool["name"].as_str().unwrap()));
        }
    }
}

#[cfg(test)]
mod dump {
    /// `JARVIS_DUMP_PROMPT=<file> cargo test --lib dump_system_prompt -- --ignored`: the exact prompt, for
    /// measuring Claude's replies to it outside Jarvis.
    #[test]
    #[ignore]
    fn dump_system_prompt() {
        if let Ok(path) = std::env::var("JARVIS_DUMP_PROMPT") {
            std::fs::write(path, super::system_prompt()).unwrap();
        }
    }
}

#[cfg(test)]
mod live {
    use super::*;
    /// `JARVIS_LIVE_SHOT=<jpeg> cargo test --lib live_claude_turn -- --ignored --nocapture`: one real turn through
    /// the real Claude Code on this machine (its own sign-in), timing the first action. Never runs in CI.
    #[tokio::test(flavor = "multi_thread")]
    #[ignore]
    async fn live_claude_turn() {
        let Ok(shot) = std::env::var("JARVIS_LIVE_SHOT") else { return };
        use base64::Engine as _;
        let data = base64::engine::general_purpose::STANDARD.encode(std::fs::read(shot).unwrap());
        let brain = CliBrain::new(Some("sonnet")).unwrap();
        tokio::time::sleep(std::time::Duration::from_secs(7)).await; // the warm spare is up
        let turn = vec![json!({"role":"user","content":[
            {"type":"text","text":"Open the Instagram page of MrBeast, then scroll down a little."},
            {"type":"image","source":{"type":"base64","media_type":"image/jpeg","data":data}}]})];
        let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel::<Call>();
        let started = std::time::Instant::now();
        let watch = tokio::spawn(async move {
            let mut seen = Vec::new();
            while let Some(call) = rx.recv().await {
                seen.push((started.elapsed().as_secs_f64(), call.name.clone(), call.arguments.clone()));
            }
            seen
        });
        let reply = brain.complete("live", 1, &turn, tx).await.unwrap();
        let total = started.elapsed().as_secs_f64();
        let seen = watch.await.unwrap();
        println!("LIVE total={total:.2}s say={:?} calls={seen:?}", reply.text);
        assert!(!seen.is_empty() && seen[0].0 < total);
    }
}
