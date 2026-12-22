//! Physical-pixel Win32 desktop. No window handles cross thread boundaries.

pub(crate) mod gdi;
mod input;

use std::{
    io,
    ptr::{null, null_mut},
};
use windows_sys::{
    Win32::{
        Foundation::{HWND, LPARAM, POINT, RECT},
        Graphics::Gdi::{EnumDisplayMonitors, GetMonitorInfoW, HDC, HMONITOR, MONITORINFOEXW},
        UI::{
            HiDpi::{GetDpiForMonitor, MDT_EFFECTIVE_DPI},
            Input::KeyboardAndMouse::{GetAsyncKeyState, VK_LBUTTON, VK_RBUTTON},
            WindowsAndMessaging::*,
        },
    },
    core::{PCWSTR, w},
};

use super::*;
use gdi::{Dib, PhysicalPixels};
pub(crate) use input::is_own_input;

pub(crate) const PILL_PROPERTY: PCWSTR = w!("Jarvis.Pill");

/// Jarvis's own windows (pill, menu, settings), so the input hook can tell a press on them from a
/// press elsewhere by rectangle, not only by WindowFromPoint: a layered window that is re-drawing
/// (the hover redraw as the pointer reaches Confirm) can miss WindowFromPoint's per-pixel hit test,
/// and a Confirm click was then taken as the user grabbing control (CI run 49954614118, G4).
pub(crate) static OVERLAY_WINDOWS: [std::sync::atomic::AtomicIsize; 8] =
    [const { std::sync::atomic::AtomicIsize::new(0) }; 8];

pub(crate) fn register_overlay_window(hwnd: HWND) {
    use std::sync::atomic::Ordering;
    for slot in &OVERLAY_WINDOWS {
        if slot.compare_exchange(0, hwnd as isize, Ordering::SeqCst, Ordering::SeqCst).is_ok() {
            return;
        }
    }
}

pub(crate) fn forget_overlay_window(hwnd: HWND) {
    use std::sync::atomic::Ordering;
    for slot in &OVERLAY_WINDOWS {
        let _ = slot.compare_exchange(hwnd as isize, 0, Ordering::SeqCst, Ordering::SeqCst);
    }
}

/// True when `pt` is on one of Jarvis's own visible windows.
pub(crate) fn point_on_overlay(pt: POINT) -> bool {
    use std::sync::atomic::Ordering;
    if unsafe { !GetPropW(WindowFromPoint(pt), PILL_PROPERTY).is_null() } {
        return true;
    }
    OVERLAY_WINDOWS.iter().any(|slot| {
        let hwnd = slot.load(Ordering::SeqCst) as HWND;
        if hwnd.is_null() || unsafe { IsWindowVisible(hwnd) } == 0 {
            return false;
        }
        let mut r = RECT::default();
        let got = unsafe { GetWindowRect(hwnd, &mut r) };
        got != 0 && rect_contains(&r, pt)
    })
}

pub(crate) fn rect_contains(r: &RECT, pt: POINT) -> bool {
    pt.x >= r.left && pt.x < r.right && pt.y >= r.top && pt.y < r.bottom
}

#[derive(Clone)]
pub struct Win32Desktop {
    core: Arc<DesktopCore>,
}

fn backend(error: io::Error) -> DesktopError {
    DesktopError::Backend(error.to_string())
}

impl Win32Desktop {
    pub fn new() -> Result<Self, DesktopError> {
        let desktop = Self {
            core: Arc::default(),
        };
        desktop.monitors()?;
        // Probe the actual input desktop. A service may have display metrics
        // but no permission to read pixels from the interactive session.
        Dib::capture(Rect {
            x: 0,
            y: 0,
            width: 1,
            height: 1,
        })
        .map_err(|error| DesktopError::Unavailable(error.to_string()))?;
        // 1.5.33 (Joel 20 Dec 2026 11:39am: "I want the mouse to always be on screen when Jarvis is open"): Jarvis's
        // own pointer starts in the middle of the main screen, so its ring shows from the moment Jarvis opens.
        if input::own_pointer().is_none()
            && let Ok(monitors) = desktop.monitors()
            && let Some(m) = monitors.iter().find(|m| m.primary).or(monitors.first())
        {
            let _ = input::move_to(m.bounds.x + m.bounds.width as i32 / 2, m.bounds.y + m.bounds.height as i32 / 2);
        }
        Ok(desktop)
    }
}

fn rect(raw: RECT) -> Rect {
    Rect {
        x: raw.left,
        y: raw.top,
        width: raw.right.abs_diff(raw.left),
        height: raw.bottom.abs_diff(raw.top),
    }
}

unsafe extern "system" fn collect_monitor(
    monitor: HMONITOR,
    _: HDC,
    _: *mut RECT,
    data: LPARAM,
) -> i32 {
    // EnumDisplayMonitors invokes the callback synchronously.
    unsafe { &mut *(data as *mut Vec<HMONITOR>) }.push(monitor);
    1
}

fn monitor_info(monitor: HMONITOR) -> Result<MonitorInfo, DesktopError> {
    let mut info = MONITORINFOEXW::default();
    info.monitorInfo.cbSize = size_of::<MONITORINFOEXW>() as u32;
    if unsafe { GetMonitorInfoW(monitor, (&raw mut info).cast()) } == 0 {
        return Err(backend(io::Error::last_os_error()));
    }
    let (mut dpi, mut vertical) = (0, 0);
    let result = unsafe { GetDpiForMonitor(monitor, MDT_EFFECTIVE_DPI, &mut dpi, &mut vertical) };
    if result < 0 || dpi == 0 {
        return Err(DesktopError::Backend(format!(
            "GetDpiForMonitor: {result:#x}"
        )));
    }
    let device = info
        .szDevice
        .split(|&ch| ch == 0)
        .next()
        .unwrap_or_default();
    Ok(MonitorInfo {
        id: String::from_utf16_lossy(device),
        bounds: rect(info.monitorInfo.rcMonitor),
        scale_factor: f64::from(dpi) / 96.0,
        primary: info.monitorInfo.dwFlags & MONITORINFOF_PRIMARY != 0,
    })
}

pub(crate) fn exclude_from_capture(hwnd: HWND) -> bool {
    let mut actual = WDA_NONE;
    unsafe {
        SetWindowDisplayAffinity(hwnd, WDA_EXCLUDEFROMCAPTURE) != 0
            && GetWindowDisplayAffinity(hwnd, &mut actual) != 0
            && actual == WDA_EXCLUDEFROMCAPTURE
    }
}

fn probe_exclusion() -> bool {
    unsafe {
        let hwnd = CreateWindowExW(
            WS_EX_LAYERED | WS_EX_NOACTIVATE | WS_EX_TOOLWINDOW,
            w!("STATIC"),
            null(),
            WS_POPUP,
            0,
            0,
            1,
            1,
            null_mut(),
            null_mut(),
            null_mut(),
            null(),
        );
        if hwnd.is_null() {
            return false;
        }
        let excluded = exclude_from_capture(hwnd);
        DestroyWindow(hwnd);
        excluded
    }
}

impl Driver for Win32Desktop {
    fn core(&self) -> &DesktopCore {
        &self.core
    }

    fn monitors(&self) -> Result<Vec<MonitorInfo>, DesktopError> {
        let _pixels = PhysicalPixels::enter().map_err(backend)?;
        let mut handles: Vec<HMONITOR> = Vec::new();
        let ok = unsafe {
            EnumDisplayMonitors(
                null_mut(),
                null(),
                Some(collect_monitor),
                (&raw mut handles) as LPARAM,
            )
        };
        if ok == 0 || handles.is_empty() {
            return Err(DesktopError::Unavailable(format!(
                "EnumDisplayMonitors: {}",
                io::Error::last_os_error()
            )));
        }
        let mut monitors = handles
            .into_iter()
            .map(monitor_info)
            .collect::<Result<Vec<_>, _>>()?;
        // A change in enumeration order alone does not invalidate a frame.
        monitors.sort_by(|a, b| a.id.cmp(&b.id));
        Ok(monitors)
    }

    fn capture(&self, bounds: Rect) -> Result<RgbaImage, DesktopError> {
        Dib::capture(bounds).map_err(backend)
    }

    fn active_window(&self) -> Result<Option<WindowInfo>, DesktopError> {
        let _pixels = PhysicalPixels::enter().map_err(backend)?;
        unsafe {
            let hwnd = GetForegroundWindow();
            if hwnd.is_null() {
                return Ok(None);
            }
            let mut title = vec![0; GetWindowTextLengthW(hwnd) as usize + 1];
            let length = GetWindowTextW(hwnd, title.as_mut_ptr(), title.len() as i32);
            let mut class = [0; 256];
            let class_len = GetClassNameW(hwnd, class.as_mut_ptr(), class.len() as i32);
            let mut bounds = RECT::default();
            Ok(Some(WindowInfo {
                id: format!("{hwnd:p}"),
                title: String::from_utf16_lossy(&title[..length as usize]),
                app: (class_len > 0)
                    .then(|| String::from_utf16_lossy(&class[..class_len as usize])),
                bounds: (GetWindowRect(hwnd, &mut bounds) != 0).then(|| rect(bounds)),
            }))
        }
    }

    fn close_button(&self, x: i32, y: i32) -> Option<String> {
        let _pixels = PhysicalPixels::enter().ok()?;
        unsafe {
            let root = GetAncestor(WindowFromPoint(POINT { x, y }), GA_ROOT);
            // Dialogs and popups belong to another window: closing those is normal work.
            if root.is_null() || !GetWindow(root, GW_OWNER).is_null() {
                return None;
            }
            let at = (((y as u16 as u32) << 16) | x as u16 as u32) as i32 as LPARAM;
            let mut hit = 0usize;
            if SendMessageTimeoutW(root, WM_NCHITTEST, 0, at, SMTO_ABORTIFHUNG, 100, &mut hit) == 0 || hit as u32 != HTCLOSE {
                return None;
            }
            let mut title = [0u16; 256];
            let n = GetWindowTextW(root, title.as_mut_ptr(), title.len() as i32).max(0) as usize;
            Some(String::from_utf16_lossy(&title[..n]))
        }
    }

    fn pointer(&self) -> Result<Option<(i32, i32, bool, bool)>, DesktopError> {
        let mut point = POINT::default();
        unsafe {
            if GetPhysicalCursorPos(&mut point) == 0 {
                return Err(backend(io::Error::last_os_error()));
            }
            // Jarvis's own pointer, not the person's cursor (FOUNDER-RULE Joel 18 Dec 2026: its own mouse).
            let (x, y) = input::own_pointer().unwrap_or((point.x, point.y));
            Ok(Some((
                x,
                y,
                GetAsyncKeyState(VK_LBUTTON.into()) < 0,
                GetAsyncKeyState(VK_RBUTTON.into()) < 0,
            )))
        }
    }

    fn move_to(&self, x: i32, y: i32) -> Result<(), DesktopError> {
        input::move_to(x, y)
    }

    fn button(&self, button: MouseButton, pressed: bool) -> Result<(), DesktopError> {
        input::button(button, pressed)
    }

    fn wheel(&self, delta: i32) -> Result<(), DesktopError> {
        input::wheel(delta)
    }

    fn key(&self, key: &str, pressed: bool) -> Result<(), DesktopError> {
        input::key(key, pressed)
    }

    async fn type_text(&self, text: &str) -> Result<(), DesktopError> {
        driver::type_chars(text, self.pace().per_char, input::type_char).await
    }

    fn pace(&self) -> crate::settings::Pace {
        crate::settings::pace()
    }

    fn input_events(&self) -> BoxStream<'static, Result<InputEvent, DesktopError>> {
        input::events()
    }

    fn caps(&self) -> Capabilities {
        Capabilities {
            capture: true,
            capture_exclusion: probe_exclusion(),
            input_injection: true,
            physical_input_monitoring: input::Hooks::install().is_ok(),
        }
    }
}

#[cfg(test)]
mod overlay_hit_tests {
    use super::*;
    #[test]
    fn a_press_inside_the_pill_rectangle_is_on_the_overlay() {
        let pill = RECT { left: 184, top: 18, right: 840, bottom: 94 };
        assert!(rect_contains(&pill, POINT { x: 620, y: 56 }));
        assert!(!rect_contains(&pill, POINT { x: 620, y: 94 }));
        assert!(!rect_contains(&pill, POINT { x: 100, y: 56 }));
    }
}
