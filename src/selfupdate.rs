#![cfg_attr(not(target_os = "windows"), allow(dead_code))]
//! Rust Jarvis updates itself (Joel 18 Dec 2026: "make sure that the one we make with Rust can update itself").
//!
//! Same signed feed the Python 0.3.x builds use (<feed url>/latest.json):
//! `{"manifest": "<json>", "sig": "<base64 ed25519 over 'skydive-update-v1\n' + manifest>"}`. The manifest names an
//! app zip whose size and SHA-256 are signed; inside it `rust.txt` names the Rust zip (`Jarvis-x.y.z.zip`) with its
//! own size and SHA-256. So every byte Jarvis installs is covered by the pinned key.
//!
//! Flow: check 5 s after start and every 2 min (Joel 18 Dec 2026: "update itself almost instantly") -> download and check -> unpack to `update\stage` -> when nobody has
//! used Jarvis for 2 minutes, swap the files in (old ones kept as `<name>.old-update.<ext>`) -> the old exe, renamed, watches the
//! new one start; if it dies within 20 s the old files go back, the version is marked bad for 24 h, old Jarvis
//! restarts. Nothing here runs a file that failed a check.
//!
//! Test hooks work only with `JARVIS_TEST_LOG` set (CI): `JARVIS_UPDATE_URL`, `JARVIS_UPDATE_PUB` (hex),
//! `JARVIS_TEST_VERSION` (pretend to be this version), `JARVIS_UPDATE_FIRST_MS`, `JARVIS_UPDATE_IDLE_MS`.

use std::{
    io::{Read, Write},
    path::{Path, PathBuf},
    time::Duration,
};

use base64::Engine as _;
use sha2::{Digest, Sha256};

pub const DOMAIN: &[u8] = b"skydive-update-v1\n";
/// Vantage update key, public half (same key pinned in the 0.3.x update.py).
pub const UPDATE_PUB_HEX: &str = "0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef";
pub const DEFAULT_URL: &str = "https://update.invalid/JJJJJJJJJJJJJJJJJJJJJJJJJJJJ";
const MAX_APP_ZIP: u64 = 20 * 1024 * 1024;
const MAX_RUST_ZIP: u64 = 600 * 1024 * 1024;
pub const OLD_SUFFIX: &str = ".old-update";

#[derive(Debug, Clone, PartialEq)]
pub struct Signed {
    pub version: String,
    pub file: String,
    pub size: u64,
    pub sha256: String,
}

#[derive(Debug, Clone)]
pub struct Staged {
    pub version: String,
    pub dir: PathBuf,
}

fn test_env(name: &str) -> Option<String> {
    if jarvis::testhook::enabled() { std::env::var(name).ok().filter(|v| !v.is_empty()) } else { None }
}

pub fn current_version() -> String {
    test_env("JARVIS_TEST_VERSION").unwrap_or_else(|| env!("CARGO_PKG_VERSION").to_owned())
}

pub fn parse_ver(v: &str) -> Option<(u32, u32, u32)> {
    let mut it = v.trim().split('.');
    let out = (it.next()?.parse().ok()?, it.next()?.parse().ok()?, it.next()?.parse().ok()?);
    it.next().is_none().then_some(out)
}

fn name_ok(name: &str) -> bool {
    !name.is_empty()
        && name.len() <= 80
        && name.chars().all(|c| c.is_ascii_alphanumeric() || "._-".contains(c))
        && !name.starts_with('.')
}

fn hex_sha(bytes: &[u8]) -> String {
    format!("{:x}", Sha256::digest(bytes))
}

fn pub_key() -> Result<[u8; 32], String> {
    let hex = test_env("JARVIS_UPDATE_PUB").unwrap_or_else(|| UPDATE_PUB_HEX.to_owned());
    let bytes: Vec<u8> = (0..hex.trim().len())
        .step_by(2)
        .map(|i| u8::from_str_radix(hex.trim().get(i..i + 2).unwrap_or("zz"), 16))
        .collect::<Result<_, _>>()
        .map_err(|_| "bad update key".to_owned())?;
    bytes.try_into().map_err(|_| "bad update key length".to_owned())
}

fn base_url() -> String {
    test_env("JARVIS_UPDATE_URL").unwrap_or_else(|| DEFAULT_URL.to_owned()).trim_end_matches('/').to_owned()
}

fn check_fields(v: &serde_json::Value, max: u64) -> Result<Signed, String> {
    let s = |k: &str| v.get(k).and_then(|x| x.as_str()).map(str::to_owned).ok_or(format!("manifest missing {k}"));
    let signed = Signed {
        version: s("version")?,
        file: s("file")?,
        size: v.get("size").and_then(|x| x.as_u64()).ok_or("manifest missing size")?,
        sha256: s("sha256")?,
    };
    if parse_ver(&signed.version).is_none() {
        return Err(format!("bad version {:?}", signed.version));
    }
    if signed.sha256.len() != 64 || !signed.sha256.chars().all(|c| matches!(c, '0'..='9' | 'a'..='f')) || !name_ok(&signed.file) {
        return Err("manifest has a bad sha256 or file name".into());
    }
    if signed.size == 0 || signed.size > max {
        return Err("manifest size out of range".into());
    }
    Ok(signed)
}

/// Checks the feed signature against `key`; returns the signed app-zip entry.
pub fn verify_feed(feed: &[u8], key: &[u8; 32]) -> Result<Signed, String> {
    use ed25519_dalek::{Signature, Verifier, VerifyingKey};
    let feed: serde_json::Value = serde_json::from_slice(feed).map_err(|_| "malformed update feed")?;
    let text = feed.get("manifest").and_then(|m| m.as_str()).ok_or("malformed update feed")?;
    let sig = feed
        .get("sig")
        .and_then(|s| s.as_str())
        .and_then(|s| base64::engine::general_purpose::STANDARD.decode(s).ok())
        .and_then(|b| <[u8; 64]>::try_from(b.as_slice()).ok())
        .ok_or("malformed update feed")?;
    let key = VerifyingKey::from_bytes(key).map_err(|_| "bad update key")?;
    let mut msg = DOMAIN.to_vec();
    msg.extend_from_slice(text.as_bytes());
    key.verify(&msg, &Signature::from_bytes(&sig)).map_err(|_| "update signature is NOT valid: ignored")?;
    check_fields(&serde_json::from_str(text).map_err(|_| "manifest is not JSON")?, MAX_APP_ZIP)
}

/// Reads VERSION and rust.txt from the signed app zip; returns the Rust zip entry.
pub fn rust_entry(app_zip: &[u8], want_version: &str) -> Result<Signed, String> {
    let mut zip = zip::ZipArchive::new(std::io::Cursor::new(app_zip)).map_err(|e| format!("app zip: {e}"))?;
    let mut read = |name: &str| -> Result<String, String> {
        let mut f = zip.by_name(name).map_err(|_| format!("update has no {name}"))?;
        let mut s = String::new();
        f.by_ref().take(64 * 1024).read_to_string(&mut s).map_err(|e| e.to_string())?;
        Ok(s)
    };
    if read("VERSION")?.trim() != want_version {
        return Err("VERSION inside the update does not match the signed manifest".into());
    }
    let meta: serde_json::Value = serde_json::from_str(&read("rust.txt")?).map_err(|_| "rust.txt is not JSON")?;
    let entry = check_fields(&meta, MAX_RUST_ZIP)?;
    if entry.version != want_version {
        return Err("rust.txt version does not match the signed manifest".into());
    }
    Ok(entry)
}

/// Unpacks `Jarvis/<file>` entries (plain names, one folder level for THIRD_PARTY_LICENSES) into `dest`.
pub fn unpack(zip_path: &Path, dest: &Path) -> Result<(), String> {
    let file = std::fs::File::open(zip_path).map_err(|e| e.to_string())?;
    let mut zip = zip::ZipArchive::new(file).map_err(|e| format!("Jarvis zip: {e}"))?;
    if dest.exists() {
        std::fs::remove_dir_all(dest).map_err(|e| format!("clear stage: {e}"))?;
    }
    let mut saw_exe = false;
    for i in 0..zip.len() {
        let mut entry = zip.by_index(i).map_err(|e| e.to_string())?;
        let Some(path) = entry.enclosed_name() else { return Err(format!("unsafe path in update: {}", entry.name())) };
        let parts: Vec<String> = path.components().map(|c| c.as_os_str().to_string_lossy().into_owned()).collect();
        if entry.is_dir() && parts == ["Jarvis"] {
            continue;
        }
        if parts.first().map(String::as_str) != Some("Jarvis") || parts.len() < 2 || parts.len() > 3 {
            return Err(format!("unexpected file in update: {}", entry.name()));
        }
        if parts[1..].iter().any(|p| !name_ok(p)) {
            return Err(format!("unsafe name in update: {}", entry.name()));
        }
        let out = parts[1..].iter().fold(dest.to_path_buf(), |p, s| p.join(s));
        if entry.is_dir() {
            std::fs::create_dir_all(&out).map_err(|e| e.to_string())?;
            continue;
        }
        if out.parent().is_some_and(|p| std::fs::create_dir_all(p).is_err()) {
            return Err("cannot make the stage folder".into());
        }
        saw_exe |= parts.len() == 2 && parts[1].eq_ignore_ascii_case("jarvis.exe");
        let mut w = std::fs::File::create(&out).map_err(|e| e.to_string())?;
        std::io::copy(&mut entry, &mut w).map_err(|e| e.to_string())?;
    }
    if !saw_exe {
        return Err("update has no jarvis.exe".into());
    }
    Ok(())
}

fn files_under(dir: &Path) -> Vec<PathBuf> {
    let mut out = Vec::new();
    let Ok(rd) = std::fs::read_dir(dir) else { return out };
    for e in rd.flatten() {
        let p = e.path();
        if p.is_dir() { out.extend(files_under(&p)) } else { out.push(p) }
    }
    out
}

fn same_file(a: &Path, b: &Path) -> bool {
    let (Ok(ma), Ok(mb)) = (std::fs::metadata(a), std::fs::metadata(b)) else { return false };
    if ma.len() != mb.len() {
        return false;
    }
    let hash = |p: &Path| -> Option<Vec<u8>> {
        let mut f = std::fs::File::open(p).ok()?;
        let mut h = Sha256::new();
        std::io::copy(&mut f, &mut h).ok()?;
        Some(h.finalize().to_vec())
    };
    hash(a).is_some() && hash(a) == hash(b)
}

/// `jarvis.exe` -> `jarvis.old-update.exe` (the extension stays, so Windows still runs the old exe as the watcher).
pub fn old_of(p: &Path) -> PathBuf {
    let name = p.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
    let new = match name.rsplit_once('.') {
        Some((stem, ext)) => format!("{stem}{OLD_SUFFIX}.{ext}"),
        None => format!("{name}{OLD_SUFFIX}"),
    };
    p.with_file_name(new)
}

fn is_old(p: &Path) -> bool {
    p.file_name().is_some_and(|n| n.to_string_lossy().contains(OLD_SUFFIX))
}

/// Puts the staged files into `install`. A changed file is renamed to `<name>.old-update` first (Windows lets a
/// running exe be renamed, never overwritten); unchanged files (the 148 MB speech model) are left alone.
/// Returns the files it replaced or added. On any failure it puts everything back itself.
pub fn apply(stage: &Path, install: &Path) -> Result<Vec<PathBuf>, String> {
    let mut done: Vec<PathBuf> = Vec::new();
    let result = (|| {
        for src in files_under(stage).into_iter().filter(|p| !is_old(p)) {
            let rel = src.strip_prefix(stage).map_err(|e| e.to_string())?;
            let dst = install.join(rel);
            // A test record or log packed by the build never replaces this computer's own.
            if rel.extension().is_some_and(|e| e.eq_ignore_ascii_case("log")) {
                continue;
            }
            if dst.exists() && same_file(&src, &dst) {
                continue;
            }
            if let Some(p) = dst.parent() {
                std::fs::create_dir_all(p).map_err(|e| e.to_string())?;
            }
            // A copy left by an earlier update is stale: a rollback must never restore it.
            let old = old_of(&dst);
            let _ = std::fs::remove_file(&old);
            if dst.exists() {
                std::fs::rename(&dst, &old).map_err(|e| format!("rename {}: {e}", dst.display()))?;
            }
            done.push(dst.clone());
            std::fs::copy(&src, &dst).map_err(|e| format!("copy {}: {e}", dst.display()))?;
        }
        Ok::<(), String>(())
    })();
    match result {
        Ok(()) => Ok(done),
        Err(e) => {
            rollback(&done);
            Err(e)
        }
    }
}

/// Undoes `apply`: each replaced file gets its `.old-update` copy back; added files are removed.
pub fn rollback(changed: &[PathBuf]) {
    for dst in changed {
        let old = old_of(dst);
        if old.exists() {
            let _ = std::fs::remove_file(dst);
            if std::fs::rename(&old, dst).is_err() {
                let _ = std::fs::copy(&old, dst);
            }
        } else {
            let _ = std::fs::remove_file(dst);
        }
    }
}

/// Deletes leftover `.old-update` files from an earlier update (the running exe's own name is skipped by Windows).
pub fn clean_old(install: &Path) {
    for f in files_under(install) {
        if is_old(&f) {
            let _ = std::fs::remove_file(f);
        }
    }
}

pub fn install_dir() -> Option<PathBuf> {
    std::env::current_exe().ok()?.parent().map(Path::to_path_buf)
}

fn update_dir(install: &Path) -> PathBuf {
    install.join("update")
}

/// Versions that failed to start here in the last 24 h.
pub fn is_bad(install: &Path, version: &str) -> bool {
    let Ok(text) = std::fs::read_to_string(update_dir(install).join("bad.json")) else { return false };
    let Ok(map) = serde_json::from_str::<serde_json::Map<String, serde_json::Value>>(&text) else { return false };
    let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_secs_f64()).unwrap_or(0.0);
    map.get(version).and_then(|t| t.as_f64()).is_some_and(|t| now - t < 86400.0)
}

pub fn mark_bad(install: &Path, version: &str) {
    let path = update_dir(install).join("bad.json");
    let mut map = std::fs::read_to_string(&path)
        .ok()
        .and_then(|t| serde_json::from_str::<serde_json::Map<String, serde_json::Value>>(&t).ok())
        .unwrap_or_default();
    let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_secs_f64()).unwrap_or(0.0);
    map.insert(version.to_owned(), now.into());
    let _ = std::fs::create_dir_all(update_dir(install));
    let _ = jarvis::settings::write_whole(&path, serde_json::Value::Object(map).to_string());
}

async fn get_limited(client: &reqwest::Client, url: &str, limit: u64) -> Result<Vec<u8>, String> {
    let resp = client.get(url).send().await.map_err(|e| format!("{url}: {e}"))?;
    if !resp.status().is_success() {
        return Err(format!("{url}: HTTP {}", resp.status()));
    }
    let bytes = resp.bytes().await.map_err(|e| e.to_string())?;
    if bytes.len() as u64 > limit {
        return Err("download too large".into());
    }
    Ok(bytes.to_vec())
}

/// One check. Ok(None) = up to date (or this version failed here before); Ok(Some) = staged and checked.
pub async fn check_once(install: &Path) -> Result<Option<Staged>, String> {
    let client = reqwest::Client::builder()
        .user_agent(format!("Jarvis-Rust/{}", current_version()))
        // No limit on the whole request: a slow link still finishes. Only a stalled one is given up.
        .connect_timeout(Duration::from_secs(30))
        .read_timeout(Duration::from_secs(120))
        .build()
        .map_err(|e| e.to_string())?;
    let base = base_url();
    let feed = get_limited(&client, &format!("{base}/latest.json"), 64 * 1024).await?;
    let signed = verify_feed(&feed, &pub_key()?)?;
    let (Some(new), Some(cur)) = (parse_ver(&signed.version), parse_ver(&current_version())) else {
        return Err("bad version".into());
    };
    if new <= cur || is_bad(install, &signed.version) {
        return Ok(None);
    }
    let app = get_limited(&client, &format!("{base}/{}", signed.file), MAX_APP_ZIP).await?;
    if app.len() as u64 != signed.size || hex_sha(&app) != signed.sha256 {
        return Err("app zip does not match the signed size/sha256".into());
    }
    let rust = rust_entry(&app, &signed.version)?;
    let up = update_dir(install);
    std::fs::create_dir_all(&up).map_err(|e| e.to_string())?;
    let stage = up.join("stage");
    let ready = up.join("STAGED");
    if std::fs::read_to_string(&ready).ok().as_deref() == Some(rust.sha256.as_str()) && stage.join("jarvis.exe").exists() {
        return Ok(Some(Staged { version: signed.version, dir: stage }));
    }
    let _ = std::fs::remove_file(&ready);
    let part = download(&client, &format!("{base}/{}", rust.file), &rust, &up).await?;
    let unpacked = unpack(&part, &stage);
    let _ = std::fs::remove_file(&part);
    unpacked?;
    std::fs::write(&ready, &rust.sha256).map_err(|e| e.to_string())?;
    Ok(Some(Staged { version: signed.version, dir: stage }))
}

/// How much of the part on disk to keep, given the answer to "bytes=<have>-": all of it on a matching 206, none on 200.
fn resume_from(status: u16, content_range: Option<&str>, have: u64) -> Result<u64, String> {
    match status {
        200 => Ok(0),
        206 if content_range.is_some_and(|r| r.starts_with(&format!("bytes {have}-"))) => Ok(have),
        _ => Err(format!("HTTP {status}")),
    }
}

/// Fetches the signed Jarvis zip into `up`, carrying on from what an interrupted try left (the laptop closed, the
/// network dropped). Whatever way it arrived, the whole file must match the signed size and hash.
async fn download(client: &reqwest::Client, url: &str, rust: &Signed, up: &Path) -> Result<PathBuf, String> {
    use futures::StreamExt;
    let name = format!("download-{}.part", rust.sha256.get(..16).unwrap_or(&rust.sha256));
    // Parts of other releases are never carried on.
    for f in files_under(up) {
        let other = f.file_name().is_some_and(|n| {
            let n = n.to_string_lossy();
            n.starts_with("download") && n.ends_with(".part") && *n != *name
        });
        if other {
            let _ = std::fs::remove_file(f);
        }
    }
    let part = up.join(&name);
    let have = std::fs::metadata(&part).map(|m| m.len()).ok().filter(|n| *n <= rust.size).unwrap_or(0);
    if have < rust.size {
        let mut req = client.get(url);
        if have > 0 {
            req = req.header("Range", format!("bytes={have}-"));
        }
        let resp = req.send().await.map_err(|e| format!("{url}: {e}"))?;
        let range = resp.headers().get("content-range").and_then(|v| v.to_str().ok());
        let keep = match resume_from(resp.status().as_u16(), range, have) {
            Ok(keep) => keep,
            Err(e) => {
                // 416 or a wrong range: the part is no use, the next check starts clean.
                if matches!(resp.status().as_u16(), 206 | 416) {
                    let _ = std::fs::remove_file(&part);
                }
                return Err(format!("{url}: {e}"));
            }
        };
        let mut open = std::fs::OpenOptions::new();
        open.create(true);
        if keep > 0 {
            open.append(true);
        } else {
            open.write(true).truncate(true);
        }
        let mut out = open.open(&part).map_err(|e| e.to_string())?;
        let mut got = keep;
        let mut stream = resp.bytes_stream();
        while let Some(chunk) = stream.next().await {
            // An error here leaves the part for the next try.
            let chunk = chunk.map_err(|e| e.to_string())?;
            got += chunk.len() as u64;
            if got > rust.size {
                drop(out);
                let _ = std::fs::remove_file(&part);
                return Err("Jarvis zip is bigger than signed".into());
            }
            out.write_all(&chunk).map_err(|e| e.to_string())?;
        }
        // The connection ended cleanly but short: keep it and carry on next time.
        if got < rust.size {
            return Err("Jarvis zip download stopped part way".into());
        }
    }
    let mut hasher = Sha256::new();
    let mut file = std::fs::File::open(&part).map_err(|e| e.to_string())?;
    let size = std::io::copy(&mut file, &mut hasher).map_err(|e| e.to_string())?;
    drop(file);
    if size != rust.size || format!("{:x}", hasher.finalize()) != rust.sha256 {
        let _ = std::fs::remove_file(&part);
        return Err("Jarvis zip does not match the signed size/sha256: ignored".into());
    }
    Ok(part)
}

/// Background checker: 5 s after start, then every 2 min (the feed is one small file). The latest staged update is published on the channel.
pub fn spawn_checker() -> tokio::sync::watch::Receiver<Option<Staged>> {
    let (tx, rx) = tokio::sync::watch::channel(None);
    let Some(install) = install_dir() else { return rx };
    let first = test_env("JARVIS_UPDATE_FIRST_MS").and_then(|v| v.parse().ok()).unwrap_or(5_000);
    tokio::spawn(async move {
        tokio::time::sleep(Duration::from_millis(first)).await;
        loop {
            match check_once(&install).await {
                Ok(Some(staged)) => {
                    eprintln!("Jarvis: update {} downloaded and checked; it installs when Jarvis is idle.", staged.version);
                    jarvis::testhook::log_always("update_staged", &staged.version);
                    let _ = tx.send(Some(staged));
                }
                Ok(None) => jarvis::testhook::log_always("update_none", current_version()),
                Err(e) => {
                    eprintln!("Jarvis: update check failed: {e}");
                    jarvis::testhook::log_always("update_error", &e);
                }
            }
            tokio::time::sleep(Duration::from_secs(120)).await;
        }
    });
    rx
}

pub fn idle_needed() -> Duration {
    Duration::from_millis(test_env("JARVIS_UPDATE_IDLE_MS").and_then(|v| v.parse().ok()).unwrap_or(20_000))
}

/// 1.6.16: set on a start that should begin asleep (hidden until the shortcut).
pub const START_ASLEEP_ENV: &str = "JARVIS_START_ASLEEP";

/// Swaps the staged files in and hands over to the renamed old exe as a start watcher. Ok = this process must exit now.
pub fn install_now(staged: &Staged, asleep: bool) -> Result<(), String> {
    let install = install_dir().ok_or("no install folder")?;
    let changed = apply(&staged.dir, &install)?;
    let exe = install.join("jarvis.exe");
    let watcher = old_of(&exe);
    let watcher = if watcher.exists() { watcher } else { exe.clone() };
    let list = update_dir(&install).join("changed.json");
    let names: Vec<String> = changed.iter().map(|p| p.to_string_lossy().into_owned()).collect();
    jarvis::settings::write_whole(&list, serde_json::to_string(&names).unwrap_or_default()).map_err(|e| e.to_string())?;
    let mut watch = std::process::Command::new(&watcher);
    // 1.6.16: an update while Jarvis is asleep (hidden) starts the new version asleep too, never popping it up.
    if asleep {
        watch.env(START_ASLEEP_ENV, "1");
    } else {
        watch.env_remove(START_ASLEEP_ENV);
    }
    let spawned = watch
        .args(["update-watch", "--pid", &std::process::id().to_string(), "--version", &staged.version])
        .arg("--dir")
        .arg(&install)
        .current_dir(&install)
        .spawn();
    if let Err(e) = spawned {
        rollback(&changed);
        return Err(format!("could not start the update watcher: {e}"));
    }
    let _ = std::fs::remove_file(update_dir(&install).join("STAGED"));
    jarvis::testhook::log_always("update_installing", &staged.version);
    Ok(())
}

#[cfg(target_os = "windows")]
fn wait_pid_exit(pid: u32, ms: u32) {
    use windows_sys::Win32::{
        Foundation::CloseHandle,
        System::Threading::{OpenProcess, PROCESS_SYNCHRONIZE, WaitForSingleObject},
    };
    unsafe {
        let h = OpenProcess(PROCESS_SYNCHRONIZE, 0, pid);
        if !h.is_null() {
            WaitForSingleObject(h, ms);
            CloseHandle(h);
        }
    }
}

#[cfg(not(target_os = "windows"))]
fn wait_pid_exit(pid: u32, ms: u32) {
    let end = std::time::Instant::now() + Duration::from_millis(ms as u64);
    while std::time::Instant::now() < end && Path::new(&format!("/proc/{pid}")).exists() {
        std::thread::sleep(Duration::from_millis(100));
    }
}

/// The new version's first 20 s (`looks` of 0.1 s). Ending with success is not a failed start: the person quit it, or
/// started Jarvis again (the newest copy closes the others with exit code 0). A crash is a non-zero code.
fn stays_up(child: &mut std::process::Child, looks: u32) -> bool {
    for _ in 0..looks {
        std::thread::sleep(Duration::from_millis(100));
        match child.try_wait() {
            Ok(None) => {}
            Ok(Some(status)) => return status.success(),
            Err(_) => return false,
        }
    }
    true
}

/// Started well: the old copies go. Did not: they come back.
fn settle(up: bool, install: &Path, changed: &[PathBuf]) {
    if up {
        clean_old(install);
    } else {
        rollback(changed);
    }
}

/// `jarvis.exe.old-update update-watch`: waits for the old Jarvis to exit, starts the new one, and rolls back if it
/// does not stay up for 20 s.
pub fn watch(pid: u32, version: &str, install: &Path) -> Result<(), String> {
    wait_pid_exit(pid, 30_000);
    let changed: Vec<PathBuf> = std::fs::read_to_string(update_dir(install).join("changed.json"))
        .ok()
        .and_then(|t| serde_json::from_str::<Vec<String>>(&t).ok())
        .unwrap_or_default()
        .into_iter()
        .map(PathBuf::from)
        .collect();
    let exe = install.join("jarvis.exe");
    let start = |exe: &Path| std::process::Command::new(exe).current_dir(install).env_remove("JARVIS_TEST_VERSION").spawn();
    let up = match start(&exe) {
        Ok(mut child) => stays_up(&mut child, 200),
        Err(e) => {
            eprintln!("Jarvis: could not start the new version: {e}");
            false
        }
    };
    if up {
        settle(true, install, &changed);
        jarvis::testhook::log_always("update_done", version);
        return Ok(());
    }
    let msg = format!("Jarvis {version} did not start; going back to the old version.");
    eprintln!("{msg}");
    jarvis::testhook::log_always("update_rollback", version);
    mark_bad(install, version);
    settle(false, install, &changed);
    let _ = std::fs::write(install.join("jarvis-error.txt"), format!("{msg}\n"));
    start(&exe).map_err(|e| format!("restart old Jarvis: {e}"))?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use ed25519_dalek::{Signer, SigningKey};

    fn feed(key: &SigningKey, manifest: &str) -> Vec<u8> {
        let mut msg = DOMAIN.to_vec();
        msg.extend_from_slice(manifest.as_bytes());
        let sig = base64::engine::general_purpose::STANDARD.encode(key.sign(&msg).to_bytes());
        serde_json::json!({"manifest": manifest, "sig": sig}).to_string().into_bytes()
    }

    #[test]
    fn live_feed_shape_verifies_and_tamper_fails() {
        let key = SigningKey::from_bytes(&[7; 32]);
        let pubk = key.verifying_key().to_bytes();
        let m = r#"{"v":1,"version":"1.1.2","file":"app-1.1.2.zip","size":67855,"sha256":"721d0328416a3b52fbe1776a23ec7494e998bb2c024eb71675d3997115ac7f8a","created":"x"}"#;
        let ok = verify_feed(&feed(&key, m), &pubk).unwrap();
        assert_eq!(ok.version, "1.1.2");
        let bad = String::from_utf8(feed(&key, m)).unwrap().replace("1.1.2", "9.9.9");
        assert!(verify_feed(bad.as_bytes(), &pubk).is_err());
        let other = SigningKey::from_bytes(&[8; 32]).verifying_key().to_bytes();
        assert!(verify_feed(&feed(&key, m), &other).is_err());
    }

    #[test]
    fn pinned_key_matches_live_feed_1_1_1() {
        // The real latest.json published 18 Dec 2026 (1.1.1) verifies against the pinned key.
        let live = r#"{"manifest":"{\"v\":1,\"version\":\"1.1.1\",\"file\":\"app-1.1.1.zip\",\"size\":67855,\"sha256\":\"721d0328416a3b52fbe1776a23ec7494e998bb2c024eb71675d3997115ac7f8a\",\"created\":\"2026-12-18T07:51:14.383Z\"}","sig":"Dn1cazOySFB7oj0SWaSyU1kBtk5PJbWJkVW91eJrlihF7eW1n1bS5svowVkOJ4gRqSoEn0VJeHSJZ6X6OTBnBQ=="}"#;
        assert_eq!(verify_feed(live.as_bytes(), &pub_key().unwrap()).unwrap().version, "1.1.1");
    }

    #[test]
    fn versions() {
        assert!(parse_ver("1.1.10") > parse_ver("1.1.9"));
        assert_eq!(parse_ver("1.1"), None);
        assert_eq!(parse_ver("1.1.1.1"), None);
    }

    fn app_zip(version: &str, rust_txt: &str) -> Vec<u8> {
        let mut buf = std::io::Cursor::new(Vec::new());
        {
            let mut z = zip::ZipWriter::new(&mut buf);
            let o = zip::write::SimpleFileOptions::default();
            z.start_file("VERSION", o).unwrap();
            z.write_all(version.as_bytes()).unwrap();
            z.start_file("rust.txt", o).unwrap();
            z.write_all(rust_txt.as_bytes()).unwrap();
            z.finish().unwrap();
        }
        buf.into_inner()
    }

    #[test]
    fn rust_txt_read_and_checked() {
        let sha = "a".repeat(64);
        let t = format!(r#"{{"version": "1.1.2", "file": "Jarvis-1.1.2.zip", "size": 100, "sha256": "{sha}"}}"#);
        assert_eq!(rust_entry(&app_zip("1.1.2", &t), "1.1.2").unwrap().file, "Jarvis-1.1.2.zip");
        assert!(rust_entry(&app_zip("1.1.3", &t), "1.1.3").is_err());
        assert!(rust_entry(&app_zip("1.1.2", &t.replace("Jarvis-1.1.2.zip", "../x.zip")), "1.1.2").is_err());
    }

    #[test]
    fn old_copies_stay_until_the_new_version_has_stayed_up() {
        let start_up = include_str!("selfupdate.rs");
        let checker = &start_up[start_up.find("pub fn spawn_checker").unwrap()..start_up.find("pub fn idle_needed").unwrap()];
        assert!(!checker.contains("clean_old("), "a new version that then dies must still be rolled back");
        let root = std::env::temp_dir().join(format!("jv-settle-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let (install, stage) = (root.join("Jarvis"), root.join("stage"));
        std::fs::create_dir_all(&install).unwrap();
        std::fs::create_dir_all(&stage).unwrap();
        for (name, old, new) in [("jarvis.exe", "old exe", "new exe"), ("vulkan-1.dll", "old dll", "new dll"), ("jarvis-record.log", "mine", "CI's")] {
            std::fs::write(install.join(name), old).unwrap();
            std::fs::write(stage.join(name), new).unwrap();
        }
        let changed = apply(&stage, &install).unwrap();
        assert_eq!(std::fs::read(install.join("jarvis-record.log")).unwrap(), b"mine");
        settle(false, &install, &changed);
        assert_eq!(std::fs::read(install.join("vulkan-1.dll")).unwrap(), b"old dll");
        let changed = apply(&stage, &install).unwrap();
        settle(true, &install, &changed);
        assert!(!old_of(&install.join("vulkan-1.dll")).exists());
        assert_eq!(std::fs::read(install.join("vulkan-1.dll")).unwrap(), b"new dll");
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn a_clean_exit_is_not_a_failed_start() {
        let run = |arg: &str| {
            let mut child = std::process::Command::new(std::env::current_exe().unwrap())
                .arg(arg)
                .stdout(std::process::Stdio::null())
                .stderr(std::process::Stdio::null())
                .spawn()
                .unwrap();
            stays_up(&mut child, 200)
        };
        assert!(run("--list"));
        assert!(!run("--no-such-option"));
    }

    /// One request answered by a tiny local server: the status line and headers given, then `body`.
    fn serve_once(head: &'static str, body: &'static [u8]) -> (String, std::thread::JoinHandle<String>) {
        let server = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let url = format!("http://{}/J.zip", server.local_addr().unwrap());
        let seen = std::thread::spawn(move || {
            let (mut s, _) = server.accept().unwrap();
            let mut req = Vec::new();
            let mut byte = [0u8; 1];
            while !req.ends_with(b"\r\n\r\n") && s.read(&mut byte).unwrap() == 1 {
                req.push(byte[0]);
            }
            write!(s, "HTTP/1.1 {head}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n", body.len()).unwrap();
            s.write_all(body).unwrap();
            String::from_utf8_lossy(&req).to_ascii_lowercase()
        });
        (url, seen)
    }

    #[tokio::test]
    async fn an_interrupted_download_carries_on_and_is_still_checked_whole() {
        let up = std::env::temp_dir().join(format!("jv-part-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&up);
        std::fs::create_dir_all(&up).unwrap();
        let rust = Signed { version: "9.9.9".into(), file: "J.zip".into(), size: 10, sha256: hex_sha(b"0123456789") };
        let part = up.join(format!("download-{}.part", &rust.sha256[..16]));
        let client = reqwest::Client::new();
        // The server honours the range: only the rest is sent.
        std::fs::write(&part, b"01234").unwrap();
        std::fs::write(up.join("download.part"), b"old").unwrap();
        let (url, seen) = serve_once("206 Partial Content\r\nContent-Range: bytes 5-9/10", b"56789");
        assert_eq!(std::fs::read(download(&client, &url, &rust, &up).await.unwrap()).unwrap(), b"0123456789");
        assert!(seen.join().unwrap().contains("range: bytes=5-"));
        assert!(!up.join("download.part").exists());
        // The server ignores the range and answers 200: start over, not appended.
        std::fs::write(&part, b"01234").unwrap();
        let (url, seen) = serve_once("200 OK", b"0123456789");
        assert_eq!(std::fs::read(download(&client, &url, &rust, &up).await.unwrap()).unwrap(), b"0123456789");
        seen.join().unwrap();
        // A carried-on file that does not match the signed hash is thrown away.
        std::fs::write(&part, b"XXXXX").unwrap();
        let (url, seen) = serve_once("206 Partial Content\r\nContent-Range: bytes 5-9/10", b"56789");
        assert!(download(&client, &url, &rust, &up).await.is_err());
        assert!(!part.exists());
        seen.join().unwrap();
        // A short answer is kept for next time.
        let (url, seen) = serve_once("200 OK", b"0123");
        assert!(download(&client, &url, &rust, &up).await.is_err());
        assert_eq!(std::fs::read(&part).unwrap(), b"0123");
        seen.join().unwrap();
        let _ = std::fs::remove_dir_all(&up);
    }

    #[test]
    fn unpack_apply_rollback() {
        let root = std::env::temp_dir().join(format!("jv-up-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let install = root.join("Jarvis");
        std::fs::create_dir_all(install.join("THIRD_PARTY_LICENSES")).unwrap();
        std::fs::write(install.join("jarvis.exe"), b"old exe").unwrap();
        std::fs::write(install.join("ggml-base.en.bin"), b"model").unwrap();
        let zpath = root.join("J.zip");
        {
            let mut z = zip::ZipWriter::new(std::fs::File::create(&zpath).unwrap());
            let o = zip::write::SimpleFileOptions::default();
            for (n, b) in [("Jarvis/jarvis.exe", "new exe"), ("Jarvis/ggml-base.en.bin", "model"), ("Jarvis/THIRD_PARTY_LICENSES/a.txt", "lic")] {
                z.start_file(n, o).unwrap();
                z.write_all(b.as_bytes()).unwrap();
            }
            z.finish().unwrap();
        }
        let stage = root.join("stage");
        unpack(&zpath, &stage).unwrap();
        let changed = apply(&stage, &install).unwrap();
        assert_eq!(changed.len(), 2, "model unchanged is skipped: {changed:?}");
        assert_eq!(std::fs::read(install.join("jarvis.exe")).unwrap(), b"new exe");
        assert_eq!(std::fs::read(old_of(&install.join("jarvis.exe"))).unwrap(), b"old exe");
        rollback(&changed);
        assert_eq!(std::fs::read(install.join("jarvis.exe")).unwrap(), b"old exe");
        assert!(!install.join("THIRD_PARTY_LICENSES/a.txt").exists());
        // An escaping path is refused.
        let evil = root.join("evil.zip");
        {
            let mut z = zip::ZipWriter::new(std::fs::File::create(&evil).unwrap());
            z.start_file("Jarvis/../../x.exe", zip::write::SimpleFileOptions::default()).unwrap();
            z.write_all(b"x").unwrap();
            z.finish().unwrap();
        }
        assert!(unpack(&evil, &root.join("s2")).is_err());
        let _ = std::fs::remove_dir_all(&root);
    }
}
