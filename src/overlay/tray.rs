//! 1.6.19 (Joel 20 Dec 2026, ideas 4 and 10): a Jarvis icon in the system tray.
//! Click it for: the version, Wake Jarvis, your last 10 tasks (tap one to run it again),
//! Start with Windows (tick on/off), Quit. Lives on the overlay thread with the pill window,
//! which receives the icon's messages (TRAY_MSG).

use std::ptr::null_mut;
use windows_sys::Win32::{
    Foundation::{HWND, POINT},
    UI::{
        Shell::{NIF_ICON, NIF_MESSAGE, NIF_TIP, NIM_ADD, NIM_DELETE, NOTIFYICONDATAW, Shell_NotifyIconW},
        WindowsAndMessaging::*,
    },
};

/// The message the tray icon sends to the pill window.
pub(super) const TRAY_MSG: u32 = WM_APP + 0x4a5;
const TRAY_ID: u32 = 1;

const CMD_WAKE: usize = 1;
const CMD_AUTOSTART: usize = 2;
const CMD_QUIT: usize = 3;
const CMD_SIR: usize = 4;
const CMD_VOICE: usize = 5;
const CMD_WAKE_WORD: usize = 6;
const CMD_HISTORY: usize = 100;

/// Posted to the pill window when something was picked; `picked` takes it.
pub(super) const TRAY_PICKED: u32 = WM_APP + 0x4a6;
static PICKED: std::sync::Mutex<Vec<Pick>> = std::sync::Mutex::new(Vec::new());
static OPEN: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

/// What the person picked in the tray menu.
pub(super) enum Pick {
    Wake,
    Quit,
    Run(String),
}

fn wide(text: &str, out: &mut [u16]) {
    for (slot, unit) in out.iter_mut().zip(text.encode_utf16().chain(std::iter::once(0))) {
        *slot = unit;
    }
    if let Some(last) = out.last_mut() {
        *last = 0;
    }
}

fn data(hwnd: HWND) -> NOTIFYICONDATAW {
    // SAFETY: NOTIFYICONDATAW is plain data; all-zero is a valid empty value.
    let mut nid: NOTIFYICONDATAW = unsafe { std::mem::zeroed() };
    nid.cbSize = std::mem::size_of::<NOTIFYICONDATAW>() as u32;
    nid.hWnd = hwnd;
    nid.uID = TRAY_ID;
    nid
}

/// A 32x32 icon drawn here: a glowing blue ring with a bright centre (no icon file needed).
fn make_icon() -> HICON {
    const N: usize = 32;
    let mut bgra = vec![0u8; N * N * 4];
    for y in 0..N {
        for x in 0..N {
            let (dx, dy) = (x as f32 - 15.5, y as f32 - 15.5);
            let r = (dx * dx + dy * dy).sqrt();
            let ring = (1.0 - ((r - 11.5).abs() / 3.0)).clamp(0.0, 1.0);
            let core = (1.0 - r / 5.0).clamp(0.0, 1.0);
            let a = ring.max(core);
            let i = (y * N + x) * 4;
            // premultiplied-looking light blue, alpha in the 4th byte
            bgra[i] = (255.0 * a) as u8;
            bgra[i + 1] = (220.0 * a) as u8;
            bgra[i + 2] = (90.0 * a) as u8;
            bgra[i + 3] = (255.0 * a) as u8;
        }
    }
    let mask = vec![0u8; N * N / 8];
    // SAFETY: buffers are the sizes CreateIcon expects for a 32x32, 32-bit icon.
    unsafe { CreateIcon(null_mut(), N as i32, N as i32, 1, 32, mask.as_ptr(), bgra.as_ptr()) }
}

/// Put the icon in the tray. Safe to call again (Explorer restarted): it re-adds.
pub(super) fn add(hwnd: HWND) {
    if crate::testhook::enabled() {
        crate::testhook::log_always("tray", "add");
        return;
    }
    let mut nid = data(hwnd);
    nid.uFlags = NIF_ICON | NIF_MESSAGE | NIF_TIP;
    nid.uCallbackMessage = TRAY_MSG;
    nid.hIcon = make_icon();
    if nid.hIcon.is_null() {
        // SAFETY: a stock icon, never freed.
        nid.hIcon = unsafe { LoadIconW(null_mut(), IDI_APPLICATION) };
    }
    wide(&format!("Jarvis {}", env!("CARGO_PKG_VERSION")), &mut nid.szTip);
    // SAFETY: nid is fully set up and outlives the call.
    unsafe { Shell_NotifyIconW(NIM_ADD, &nid) };
}

pub(super) fn remove(hwnd: HWND) {
    let nid = data(hwnd);
    // SAFETY: as above.
    unsafe { Shell_NotifyIconW(NIM_DELETE, &nid) };
}

const RUN_KEY: &str = r"HKCU\Software\Microsoft\Windows\CurrentVersion\Run";

fn reg(args: &[&str]) -> bool {
    use std::os::windows::process::CommandExt;
    const CREATE_NO_WINDOW: u32 = 0x0800_0000;
    std::process::Command::new("reg")
        .args(args)
        .creation_flags(CREATE_NO_WINDOW)
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .status()
        .is_ok_and(|s| s.success())
}

fn flag_path() -> Option<std::path::PathBuf> {
    let home = std::env::var_os("USERPROFILE")?;
    Some(std::path::PathBuf::from(home).join(".config").join("jarvis").join("no-autostart"))
}

/// Start with Windows is on unless the person turned it off in the tray (the flag file).
pub fn autostart_wanted() -> bool {
    !flag_path().is_some_and(|p| p.exists())
}

fn set_autostart(on: bool) {
    let Some(flag) = flag_path() else { return };
    if on {
        let _ = std::fs::remove_file(&flag);
        if let Ok(exe) = std::env::current_exe() {
            let value = format!("\"{}\" --background", exe.display());
            reg(&["add", RUN_KEY, "/v", "Jarvis", "/t", "REG_SZ", "/d", &value, "/f"]);
        }
    } else {
        if let Some(dir) = flag.parent() {
            let _ = std::fs::create_dir_all(dir);
        }
        let _ = std::fs::write(&flag, "off");
        reg(&["delete", RUN_KEY, "/v", "Jarvis", "/f"]);
    }
}

/// What was picked since the last call.
pub(super) fn picked() -> Vec<Pick> {
    std::mem::take(&mut *PICKED.lock().unwrap_or_else(|e| e.into_inner()))
}

/// The icon's message: on a left or right click, show the menu. An open menu holds its thread until it closes, so it
/// has a thread and an owner window of its own: the overlay thread (the pill, and "stop") carries on.
pub(super) fn on_message(hwnd: HWND, lp: isize) {
    use std::sync::atomic::Ordering::SeqCst;
    let event = (lp as u32) & 0xFFFF;
    if event != WM_LBUTTONUP && event != WM_RBUTTONUP && event != WM_CONTEXTMENU {
        return;
    }
    if OPEN.swap(true, SeqCst) {
        return;
    }
    let pill = hwnd as usize;
    let started = std::thread::Builder::new().name("jarvis-tray-menu".into()).spawn(move || {
        // SAFETY: a plain hidden window of a system class, made and destroyed on this thread.
        let owner = unsafe {
            CreateWindowExW(WS_EX_TOOLWINDOW, windows_sys::core::w!("STATIC"), std::ptr::null(), WS_POPUP, 0, 0, 0, 0, null_mut(), null_mut(), null_mut(), std::ptr::null())
        };
        if !owner.is_null() {
            let pick = choose(owner);
            // SAFETY: owner is this thread's own window.
            unsafe { DestroyWindow(owner) };
            if let Some(pick) = pick {
                PICKED.lock().unwrap_or_else(|e| e.into_inner()).push(pick);
                // SAFETY: posting to a window that has gone just fails.
                unsafe { PostMessageW(pill as HWND, TRAY_PICKED, 0, 0) };
            }
        }
        OPEN.store(false, SeqCst);
    });
    if started.is_err() {
        OPEN.store(false, SeqCst);
    }
}

/// Show the menu and return what was picked.
fn choose(hwnd: HWND) -> Option<Pick> {
    let tasks = crate::history::recent();
    let autostart = autostart_wanted();
    // SAFETY: plain Win32 menu calls on this (the window's own) thread; the menu is destroyed before return.
    let picked = unsafe {
        let menu = CreatePopupMenu();
        if menu.is_null() {
            return None;
        }
        let mut buf = [0u16; 128];
        wide(&format!("Jarvis {}", env!("CARGO_PKG_VERSION")), &mut buf);
        AppendMenuW(menu, MF_STRING | MF_GRAYED, 0, buf.as_ptr());
        AppendMenuW(menu, MF_SEPARATOR, 0, std::ptr::null());
        wide("Wake Jarvis  (Ctrl+Shift+Space)", &mut buf);
        AppendMenuW(menu, MF_STRING, CMD_WAKE, buf.as_ptr());
        let recent = CreatePopupMenu();
        if !recent.is_null() {
            if tasks.is_empty() {
                wide("No tasks yet", &mut buf);
                AppendMenuW(recent, MF_STRING | MF_GRAYED, 0, buf.as_ptr());
            }
            for (i, task) in tasks.iter().enumerate() {
                let label: String = if task.chars().count() > 60 {
                    task.chars().take(57).collect::<String>() + "..."
                } else {
                    task.clone()
                };
                let mut item = [0u16; 128];
                wide(&label.replace('&', "&&"), &mut item);
                AppendMenuW(recent, MF_STRING, CMD_HISTORY + i, item.as_ptr());
            }
            wide("Run a recent task again", &mut buf);
            AppendMenuW(menu, MF_POPUP, recent as usize, buf.as_ptr());
        }
        wide("Start with Windows", &mut buf);
        AppendMenuW(menu, MF_STRING | if autostart { MF_CHECKED } else { MF_UNCHECKED }, CMD_AUTOSTART, buf.as_ptr());
        wide("Speak replies (British voice)", &mut buf);
        AppendMenuW(menu, MF_STRING | if crate::speech::enabled() { MF_CHECKED } else { MF_UNCHECKED }, CMD_VOICE, buf.as_ptr());
        wide("Wake when I say \"Jarvis\"", &mut buf);
        AppendMenuW(menu, MF_STRING | if crate::speech::wake_wanted() { MF_CHECKED } else { MF_UNCHECKED }, CMD_WAKE_WORD, buf.as_ptr());
        wide("Call me sir", &mut buf);
        AppendMenuW(menu, MF_STRING | if crate::speech::sir_wanted() { MF_CHECKED } else { MF_UNCHECKED }, CMD_SIR, buf.as_ptr());
        AppendMenuW(menu, MF_SEPARATOR, 0, std::ptr::null());
        wide("Quit Jarvis", &mut buf);
        AppendMenuW(menu, MF_STRING, CMD_QUIT, buf.as_ptr());
        let mut at = POINT::default();
        GetCursorPos(&mut at);
        // Needed so the menu closes when the person clicks elsewhere.
        SetForegroundWindow(hwnd);
        let cmd = TrackPopupMenu(menu, TPM_RETURNCMD | TPM_NONOTIFY | TPM_RIGHTBUTTON, at.x, at.y, 0, hwnd, std::ptr::null());
        PostMessageW(hwnd, WM_NULL, 0, 0);
        DestroyMenu(menu);
        cmd as usize
    };
    match picked {
        CMD_WAKE => Some(Pick::Wake),
        CMD_QUIT => Some(Pick::Quit),
        CMD_AUTOSTART => {
            set_autostart(!autostart);
            None
        }
        CMD_SIR => {
            crate::speech::set_flag("no-sir", crate::speech::sir_wanted());
            None
        }
        CMD_WAKE_WORD => {
            crate::speech::set_flag("no-wake", crate::speech::wake_wanted());
            None
        }
        CMD_VOICE => {
            crate::speech::set_flag("quiet", crate::speech::enabled());
            None
        }
        n if n >= CMD_HISTORY => tasks.get(n - CMD_HISTORY).cloned().map(Pick::Run),
        _ => None,
    }
}
