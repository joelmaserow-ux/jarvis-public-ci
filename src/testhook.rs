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
    let Some(sink) = sink() else { return };
    let detail = detail.to_string().replace(['\r', '\n'], " ");
    {
        let mut last = sink.last.lock().unwrap();
        if last.get(event).is_some_and(|d| *d == detail) {
            return;
        }
        last.insert(event.to_string(), detail.clone());
    }
    let ms = sink.start.elapsed().as_millis();
    let _ = writeln!(sink.file.lock().unwrap(), "{ms} {event} {detail}");
}

/// Like `log`, but repeats are kept (a state that legitimately happens twice).
pub fn log_always(event: &str, detail: impl Display) {
    let Some(sink) = sink() else { return };
    sink.last.lock().unwrap().remove(event);
    log(event, detail);
}

/// True when the overlay should be left visible to screen capture (tests take screenshots).
pub fn overlay_in_shots() -> bool {
    std::env::var_os("JARVIS_OVERLAY_IN_SHOTS").is_some_and(|v| v == "1")
}
