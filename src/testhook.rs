//! Test hooks for the Windows CI runner, all behind environment variables and silent otherwise.
//!
//! * `JARVIS_TEST_LOG=<file>`: append one line per app event (`<ms> <event> <detail>`), so a driver
//!   can assert on what the app did without scraping pixels for everything.
//! * `JARVIS_TEST_AUDIO=<dir>`: a fake microphone. See `audio::testfile`.
//! * `JARVIS_OVERLAY_IN_SHOTS=1`: the overlay windows stay visible to screenshots (see `overlay::win32`).

use std::{
    fmt::Display,
    fs::{File, OpenOptions},
    io::Write,
    sync::{Mutex, OnceLock},
    time::Instant,
};

struct Sink {
    file: Mutex<File>,
    start: Instant,
    last: Mutex<std::collections::HashMap<String, String>>,
}

fn sink() -> Option<&'static Sink> {
    static SINK: OnceLock<Option<Sink>> = OnceLock::new();
    SINK.get_or_init(|| {
        let path = std::env::var_os("JARVIS_TEST_LOG")?;
        let file = OpenOptions::new().create(true).append(true).open(path).ok()?;
        Some(Sink { file: Mutex::new(file), start: Instant::now(), last: Mutex::default() })
    })
    .as_ref()
}

pub fn enabled() -> bool {
    sink().is_some()
}

/// `JARVIS_TEST_INJECTED_IS_PHYSICAL=1` (with `JARVIS_TEST_LOG`): a CI driver's injected mouse and keys count as
/// the person's own (a runner has no real hand). Jarvis's own input stays marked as its own either way.
pub fn injected_is_physical() -> bool {
    static ON: OnceLock<bool> = OnceLock::new();
    *ON.get_or_init(|| enabled() && std::env::var_os("JARVIS_TEST_INJECTED_IS_PHYSICAL").is_some())
}

/// Append `event detail` to the test log. Identical repeats of the same event are dropped.
pub fn log(event: &str, detail: impl Display) {
    write(event, detail.to_string(), true);
}

pub fn log_always(event: &str, detail: impl Display) {
    write(event, detail.to_string(), false);
}

fn write(event: &str, detail: String, dedupe: bool) {
    let detail = detail.replace(['\r', '\n'], " ");
    if let Some(sink) = sink() {
        {
            let mut last = sink.last.lock().unwrap();
            if dedupe && last.get(event).is_some_and(|d| *d == detail) {
                return;
            }
            last.insert(event.to_string(), detail.clone());
        }
        let ms = sink.start.elapsed().as_millis();
        let _ = writeln!(sink.file.lock().unwrap(), "{ms} {event} {detail}");
        return;
    }
    record_line(event, &detail, dedupe);
}

// ---- Jarvis 1.5.3: the personal test record (Joel 19 Dec 2026: "track how long it took to dictate what I said, how
// accurately, how long it took to start working and finish the job"). Outside CI the same events go to
// jarvis-record.log next to the exe, one line each: `<unix ms> <event> <detail>`. It never leaves the laptop except
// when Joel presses "Send last test to Alan" in the pill menu (`send_last_test`).

struct Record {
    file: Mutex<File>,
    last: Mutex<std::collections::HashMap<String, String>>,
}

pub fn record_path() -> Option<std::path::PathBuf> {
    Some(std::env::current_exe().ok()?.with_file_name("jarvis-record.log"))
}

fn record() -> Option<&'static Record> {
    static REC: OnceLock<Option<Record>> = OnceLock::new();
    REC.get_or_init(|| {
        if cfg!(test) || std::env::var_os("JARVIS_NO_RECORD").is_some() || sink().is_some() {
            return None;
        }
        let path = record_path()?;
        if std::fs::metadata(&path).map(|m| m.len() > 8 * 1024 * 1024).unwrap_or(false) {
            let _ = std::fs::rename(&path, path.with_file_name("jarvis-record.old.log"));
        }
        let mut file = OpenOptions::new().create(true).append(true).open(path).ok()?;
        let _ = writeln!(file, "{} start version={} pid={}", unix_ms(), env!("CARGO_PKG_VERSION"), std::process::id());
        Some(Record { file: Mutex::new(file), last: Mutex::default() })
    })
    .as_ref()
}

fn unix_ms() -> u128 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_millis()).unwrap_or(0)
}

fn record_line(event: &str, detail: &str, dedupe: bool) {
    let Some(rec) = record() else { return };
    {
        let mut last = rec.last.lock().unwrap();
        if dedupe && last.get(event).is_some_and(|d| d == detail) {
            return;
        }
        last.insert(event.to_string(), detail.to_string());
    }
    let detail: String = detail.chars().take(600).collect();
    let _ = writeln!(rec.file.lock().unwrap(), "{} {event} {detail}", unix_ms());
}

/// True when events are written somewhere (the CI log or the personal record), for call sites that build a detail
/// only when it will be kept.
pub fn recording() -> bool {
    enabled() || record().is_some()
}

const TESTLOG_URL: &str = "https://vantageaiadvisory.com/jarvis-testlog";
const TESTLOG_KEY: &str = "jtl-55dc2e55ea55e48d7af94249";

fn tail_text(path: &std::path::Path, max: usize) -> String {
    let text = std::fs::read_to_string(path).unwrap_or_default();
    if text.len() <= max {
        return text;
    }
    let mut cut = text.len() - max;
    while !text.is_char_boundary(cut) {
        cut += 1;
    }
    text[cut..].to_string()
}

/// The last `minutes` of the record (from the newest `start` line onward if that is sooner), and the tail of
/// jarvis.log. Pure, so it is tested here.
pub fn last_test(record: &str, now_ms: u128, minutes: u128) -> String {
    let from = now_ms.saturating_sub(minutes * 60_000);
    record
        .lines()
        .filter(|l| l.split(' ').next().and_then(|t| t.parse::<u128>().ok()).is_some_and(|t| t >= from))
        .collect::<Vec<_>>()
        .join("\n")
}

/// "Send last test to Alan": uploads the last 60 minutes of the record and the end of jarvis.log. Blocking; call it
/// off the UI thread. Returns a short line for the pill.
pub fn send_last_test() -> Result<String, String> {
    if cfg!(test) {
        return Err("not in tests".into());
    }
    let rec = record_path().ok_or("no record file")?;
    let body_rec = last_test(&tail_text(&rec, 4 * 1024 * 1024), unix_ms(), 60);
    if body_rec.trim().is_empty() {
        return Err("nothing recorded in the last hour".into());
    }
    let applog = tail_text(&rec.with_file_name("jarvis.log"), 64 * 1024);
    let body = serde_json::json!({
        "version": env!("CARGO_PKG_VERSION"),
        "sent_ms": unix_ms().to_string(),
        "record": body_rec,
        "applog": applog,
    });
    let rt = tokio::runtime::Builder::new_current_thread().enable_all().build().map_err(|e| e.to_string())?;
    rt.block_on(async {
        let client = reqwest::Client::builder().timeout(std::time::Duration::from_secs(30)).build().map_err(|e| e.to_string())?;
        let res = client.post(TESTLOG_URL).header("x-jarvis-testlog", TESTLOG_KEY).json(&body).send().await.map_err(|e| e.to_string())?;
        if res.status().is_success() { Ok("Sent to Alan".to_string()) } else { Err(format!("upload refused ({})", res.status())) }
    })
}

/// 1.6.24: small JSON posts to Alan (speed log, phone tasks) on the same upload endpoint and key as "Send last test".
/// `url` replaces the endpoint (tests only). Blocking; returns the reply body.
pub fn post_upload(body: &serde_json::Value, url: Option<String>) -> Result<String, String> {
    if cfg!(test) {
        return Err("not in tests".into());
    }
    let url = url.unwrap_or_else(|| TESTLOG_URL.to_string());
    let rt = tokio::runtime::Builder::new_current_thread().enable_all().build().map_err(|e| e.to_string())?;
    rt.block_on(async {
        let client = reqwest::Client::builder().timeout(std::time::Duration::from_secs(15)).build().map_err(|e| e.to_string())?;
        let res = client.post(url).header("x-jarvis-testlog", TESTLOG_KEY).json(body).send().await.map_err(|e| e.to_string())?;
        if !res.status().is_success() {
            return Err(format!("refused ({})", res.status()));
        }
        res.text().await.map_err(|e| e.to_string())
    })
}

pub fn overlay_in_shots() -> bool {
    std::env::var_os("JARVIS_OVERLAY_IN_SHOTS").is_some_and(|v| v == "1")
}

#[cfg(test)]
mod record_tests {
    #[test]
    fn last_test_keeps_only_the_window() {
        let rec = "1000 start version=x\n200000 heard open notepad\n260000 session Done";
        let out = super::last_test(rec, 300_000, 2);
        assert_eq!(out, "200000 heard open notepad\n260000 session Done");
        assert!(super::last_test("garbage line", 300_000, 2).is_empty());
    }
}
