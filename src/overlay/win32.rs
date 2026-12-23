//! Both layered windows and the message pump live on the HUD thread.

use std::{
    cell::{Cell, RefCell},
    io,
    ptr::{null, null_mut},
};
use tiny_skia::Pixmap;
use windows_sys::{
    Win32::{
        Foundation::{
            ERROR_CLASS_ALREADY_EXISTS, GetLastError, HWND, LPARAM, LRESULT, POINT, RECT, SIZE, WPARAM,
        },
        Graphics::{
            Dwm::DwmFlush,
            Gdi::{AC_SRC_ALPHA, AC_SRC_OVER, BLENDFUNCTION},
        },
        System::LibraryLoader::GetModuleHandleW,
        UI::{
            Input::KeyboardAndMouse::{
                GetAsyncKeyState, GetFocus, KEYEVENTF_KEYUP, MOD_ALT, MOD_CONTROL, MOD_NOREPEAT, MOD_SHIFT, RegisterHotKey, ReleaseCapture,
                SetCapture, SetFocus, UnregisterHotKey, VK_LBUTTON, VK_SPACE, keybd_event,
            },
            WindowsAndMessaging::*,
        },
    },
    core::{PCWSTR, w},
};

use super::native::{Pointer, Surfaces, UiInput};
use crate::settings::Shortcut;
use super::*;
use crate::desktop::win32::{
    PILL_PROPERTY, exclude_from_capture,
    gdi::{self, Dib, PhysicalPixels},
    is_own_input,
};

const CLASS: PCWSTR = w!("Jarvis.Layer");

// Which of the three windows a message is for, kept in the window's user data.
const SURFACE_PILL: isize = 1;
const SURFACE_MENU: isize = 2;
const SURFACE_SETTINGS: isize = 3;
/// The click-through drawing layer, and the small X chip shown over a hovered drawing.
const SURFACE_DRAW: isize = 4;
const SURFACE_X: isize = 5;
/// The click-through companion pointer layer (ring, trail, click pulse). Never a scene shape.
const SURFACE_FX: isize = 6;
/// 1.6.20: the four click-through edge-glow strips (listening / working).
const SURFACE_EDGE: isize = 7;

/// Ctrl+Space. WM_HOTKEY is delivered to the pill window on this (the overlay) thread.
const HOTKEY_ID: i32 = 0x4a56;
/// Ctrl+D, registered only while Jarvis's box is open.
const HOTKEY_MODE_ID: i32 = 0x4a57;
const VK_D: u32 = 0x44;
/// 1.6.16 (Joel 20 Dec 2026): Ctrl+Shift+Space always wakes Jarvis and listens, whatever the Settings shortcut is.
const HOTKEY_SUMMON_ID: i32 = 0x4a58;
/// 1.6.16: Escape, registered only while Jarvis listens: same as "dismiss Jarvis".
const HOTKEY_ESC_ID: i32 = 0x4a59;
const VK_ESC: u32 = 0x1B;
/// 1.6.23: re-registers the Esc hotkey 250 ms after Jarvis's own Escape was passed through to the app.
const ESC_REARM_TIMER: usize = 0x4a59;
/// 1.6.20 (Joel 20 Dec 2026, idea 30): Ctrl+Shift+M, always registered: microphone properly off / back on.
const HOTKEY_MUTE_ID: i32 = 0x4a5a;
const VK_M: u32 = 0x4D;
const SUMMON_VK: u32 = 0x20;
/// Ctrl+Shift+Space as the summon key, unless the Settings shortcut already is Ctrl+Shift+Space (then that one wakes it).
fn sync_summon(hwnd: HWND, shortcut: Shortcut, on: &mut bool) {
    let want = shortcut != Shortcut::CtrlShiftSpace;
    if want == *on {
        return;
    }
    if want {
        *on = unsafe { RegisterHotKey(hwnd, HOTKEY_SUMMON_ID, MOD_CONTROL | MOD_SHIFT | MOD_NOREPEAT, SUMMON_VK) } != 0;
        crate::testhook::log_always("summon_hotkey", format!("ok={on}"));
    } else {
        unsafe { UnregisterHotKey(hwnd, HOTKEY_SUMMON_ID) };
        *on = false;
    }
}
fn register(hwnd: HWND, shortcut: Shortcut) -> bool {
    let (ctrl, alt, shift, vk) = shortcut.parts();
    let mods = MOD_NOREPEAT
        | if ctrl { MOD_CONTROL } else { 0 }
        | if alt { MOD_ALT } else { 0 }
        | if shift { MOD_SHIFT } else { 0 };
    unsafe { RegisterHotKey(hwnd, HOTKEY_ID, mods, vk) != 0 }
}

/// Pixels the pointer must travel before a press counts as a drag rather than a tap.
const DRAG_SLOP: i32 = 4;
const MK_LBUTTON: usize = 0x0001;

#[derive(Clone, Copy)]
struct Drag {
    cursor: (i32, i32),
    origin: (i32, i32),
    moved: bool,
}

thread_local! {
    static DRAG: Cell<Option<Drag>> = const { Cell::new(None) };
}

fn cursor() -> (i32, i32) {
    let mut at = POINT::default();
    unsafe { GetCursorPos(&mut at) };
    (at.x, at.y)
}

fn backend(error: io::Error) -> OverlayError {
    OverlayError::Backend(error.to_string())
}

#[derive(Default)]
struct Pending {
    inputs: Vec<UiInput>,
    high_surrogate: Option<u16>,
}

impl Pending {
    fn character(&mut self, unit: u16) {
        if (0xd800..=0xdbff).contains(&unit) {
            self.high_surrogate = Some(unit);
            return;
        }
        let character = char::decode_utf16(self.high_surrogate.take().into_iter().chain([unit]))
            .find_map(Result::ok);
        match character {
            Some('\r') => self.inputs.push(UiInput::Enter),
            Some('\u{8}') => self.inputs.push(UiInput::Backspace),
            Some('\u{1b}') => self.inputs.push(UiInput::Escape),
            Some(ch) if !ch.is_control() => self.inputs.push(UiInput::Text(ch.into())),
            _ => {}
        }
    }
}

// The window procedure also receives synchronous messages (e.g. IME output)
// outside DispatchMessageW. Buffer them without retaining a pointer to Windows.
thread_local! {
    static PENDING: RefCell<Pending> = RefCell::default();
}

fn taskbar_created() -> u32 {
    static MESSAGE: std::sync::OnceLock<u32> = std::sync::OnceLock::new();
    *MESSAGE.get_or_init(|| unsafe { RegisterWindowMessageW(w!("TaskbarCreated")) })
}

unsafe extern "system" fn procedure(hwnd: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    let surface = unsafe { GetWindowLongPtrW(hwnd, GWLP_USERDATA) };
    let (x, y) = (i32::from(lp as i16), i32::from((lp >> 16) as i16));
    match msg {
        WM_MOUSEACTIVATE => return MA_NOACTIVATE as LRESULT,
        // Explorer restarted, or the taskbar came up after a login start: put the tray icon back.
        m if surface == SURFACE_PILL && m == taskbar_created() => super::tray::add(hwnd),
        WM_NCHITTEST
            if unsafe { GetWindowLongW(hwnd, GWL_EXSTYLE) } as u32 & WS_EX_TRANSPARENT != 0 =>
        {
            return HTTRANSPARENT as LRESULT;
        }
        WM_HOTKEY if wp as i32 == HOTKEY_ID => {
            PENDING.with_borrow_mut(|state| state.inputs.push(UiInput::Hotkey));
        }
        WM_HOTKEY if wp as i32 == HOTKEY_SUMMON_ID => {
            PENDING.with_borrow_mut(|state| state.inputs.push(UiInput::Summon));
        }
        WM_HOTKEY if wp as i32 == HOTKEY_ESC_ID => {
            if super::self_escape_recent() {
                // Jarvis's own Escape (a task step): hand it to the app it was meant for, never dismiss Jarvis.
                unsafe {
                    UnregisterHotKey(hwnd, HOTKEY_ESC_ID);
                    keybd_event(VK_ESC as u8, 0, 0, 0);
                    keybd_event(VK_ESC as u8, 0, KEYEVENTF_KEYUP, 0);
                    SetTimer(hwnd, ESC_REARM_TIMER, 250, None);
                }
                crate::testhook::log_always("esc_self", "passed to the app");
            } else {
                PENDING.with_borrow_mut(|state| state.inputs.push(UiInput::EscKey));
            }
        }
        WM_TIMER if wp == ESC_REARM_TIMER => {
            unsafe { KillTimer(hwnd, ESC_REARM_TIMER) };
            if super::ESC_WANTED.load(std::sync::atomic::Ordering::SeqCst) {
                unsafe { RegisterHotKey(hwnd, HOTKEY_ESC_ID, MOD_NOREPEAT, VK_ESC) };
            }
        }
        super::tray::TRAY_MSG => {
            super::tray::on_message(hwnd, lp);
        }
        super::tray::TRAY_PICKED => {
            for pick in super::tray::picked() {
                let input = match pick {
                    super::tray::Pick::Wake => UiInput::TrayWake,
                    super::tray::Pick::Quit => UiInput::TrayQuit,
                    super::tray::Pick::Run(task) => UiInput::TrayRun(task),
                };
                PENDING.with_borrow_mut(|state| state.inputs.push(input));
            }
        }
        WM_HOTKEY if wp as i32 == HOTKEY_MUTE_ID => {
            PENDING.with_borrow_mut(|state| state.inputs.push(UiInput::MicMute));
        }
        WM_HOTKEY if wp as i32 == HOTKEY_MODE_ID => {
            PENDING.with_borrow_mut(|state| state.inputs.push(UiInput::SwitchMode));
        }
        WM_LBUTTONDOWN if !is_own_input() => match surface {
            SURFACE_MENU => PENDING.with_borrow_mut(|state| state.inputs.push(UiInput::MenuClick(x, y))),
            SURFACE_SETTINGS => {
                PENDING.with_borrow_mut(|state| state.inputs.push(UiInput::SettingsClick(x, y)));
            }
            SURFACE_X => PENDING.with_borrow_mut(|state| state.inputs.push(UiInput::DrawingX)),
            SURFACE_DRAW | SURFACE_FX => {}
            _ => {
                // A press on the pill is a tap unless the pointer travels: then it is a drag.
                let mut at = RECT::default();
                unsafe {
                    GetWindowRect(hwnd, &mut at);
                    SetCapture(hwnd);
                }
                DRAG.set(Some(Drag { cursor: cursor(), origin: (at.left, at.top), moved: false }));
            }
        },
        WM_MOUSEMOVE if surface == SURFACE_PILL && wp & MK_LBUTTON != 0 => {
            if let Some(mut drag) = DRAG.get() {
                let (cx, cy) = cursor();
                let (dx, dy) = (cx - drag.cursor.0, cy - drag.cursor.1);
                if !drag.moved && dx.abs().max(dy.abs()) >= DRAG_SLOP {
                    drag.moved = true;
                }
                if drag.moved {
                    unsafe {
                        SetWindowPos(
                            hwnd,
                            null_mut(),
                            drag.origin.0 + dx,
                            drag.origin.1 + dy,
                            0,
                            0,
                            SWP_NOSIZE | SWP_NOZORDER | SWP_NOACTIVATE,
                        );
                    }
                }
                DRAG.set(Some(drag));
            }
        }
        WM_LBUTTONUP if surface == SURFACE_PILL => {
            if let Some(drag) = DRAG.take() {
                unsafe { ReleaseCapture() };
                if drag.moved {
                    let mut at = RECT::default();
                    unsafe { GetWindowRect(hwnd, &mut at) };
                    PENDING.with_borrow_mut(|state| state.inputs.push(UiInput::Dragged(at.left, at.top)));
                } else {
                    PENDING.with_borrow_mut(|state| state.inputs.push(UiInput::Click(x, y)));
                }
            }
        }
        WM_CAPTURECHANGED => DRAG.set(None),
        WM_RBUTTONUP if surface == SURFACE_PILL && !is_own_input() => {
            let (cx, cy) = cursor();
            PENDING.with_borrow_mut(|state| state.inputs.push(UiInput::RightClick(cx, cy)));
        }
        WM_CHAR if unsafe { GetFocus() } == hwnd => {
            PENDING.with_borrow_mut(|state| state.character(wp as u16));
        }
        WM_DISPLAYCHANGE | WM_DPICHANGED => {
            PENDING.with_borrow_mut(|state| state.inputs.push(UiInput::Redraw));
        }
        WM_CLOSE => PENDING.with_borrow_mut(|state| state.inputs.push(UiInput::Escape)),
        _ => return unsafe { DefWindowProcW(hwnd, msg, wp, lp) },
    }
    0
}

struct Layer(HWND);

impl Layer {
    fn new(extra: WINDOW_EX_STYLE, surface: isize, title: PCWSTR) -> Result<Self, OverlayError> {
        let hwnd = unsafe {
            CreateWindowExW(
                WS_EX_LAYERED | WS_EX_NOACTIVATE | WS_EX_TOOLWINDOW | WS_EX_TOPMOST | extra,
                CLASS,
                title,
                WS_POPUP,
                0,
                0,
                1,
                1,
                null_mut(),
                null_mut(),
                GetModuleHandleW(null()),
                null(),
            )
        };
        if hwnd.is_null() {
            return Err(OverlayError::Unavailable(
                io::Error::last_os_error().to_string(),
            ));
        }
        unsafe { SetWindowLongPtrW(hwnd, GWLP_USERDATA, surface) };
        Ok(Self(hwnd))
    }

    fn show(&self, bounds: Rect) {
        // Topmost and visible without taking focus from the app underneath.
        unsafe {
            SetWindowPos(
                self.0,
                HWND_TOPMOST,
                bounds.x,
                bounds.y,
                0,
                0,
                SWP_NOSIZE | SWP_NOACTIVATE | SWP_SHOWWINDOW,
            );
        }
    }

    fn draw(&self, image: &Pixmap, bounds: Rect) -> Result<(), OverlayError> {
        let mut bitmap = Dib::new(bounds.width, bounds.height).map_err(backend)?;
        let dc = bitmap.upload(image.data()).map_err(backend)?;
        let location = POINT {
            x: bounds.x,
            y: bounds.y,
        };
        let size = SIZE {
            cx: bounds.width as i32,
            cy: bounds.height as i32,
        };
        let blend = BLENDFUNCTION {
            BlendOp: AC_SRC_OVER as u8,
            BlendFlags: 0,
            SourceConstantAlpha: 255,
            AlphaFormat: AC_SRC_ALPHA as u8,
        };
        let ok = unsafe {
            UpdateLayeredWindow(
                self.0,
                null_mut(),
                &location,
                &size,
                dc,
                &POINT::default(),
                0,
                &blend,
                ULW_ALPHA,
            )
        };
        if ok == 0 {
            return Err(backend(io::Error::last_os_error()));
        }
        Ok(())
    }
}

impl Drop for Layer {
    fn drop(&mut self) {
        unsafe {
            RemovePropW(self.0, PILL_PROPERTY);
            crate::desktop::win32::forget_overlay_window(self.0);
            DestroyWindow(self.0);
        }
    }
}

pub(super) struct Windows {
    /// The drawing layer (covers the whole workspace, every click passes through it) and the X chip.
    drawings: Layer,
    xchip: Layer,
    fx: Layer,
    edges: Vec<Layer>,
    draw_wanted: bool,
    /// The one window you see. The menu and settings are separate pop-ups, shown on demand.
    pill: Layer,
    menu: Layer,
    settings: Layer,
    hotkey: bool,
    box_hotkey: bool,
    summon_hotkey: bool,
    esc_hotkey: bool,
    shortcut: Shortcut,
    hotkey_note: Option<String>,
    excluded: bool,
    visible: bool,
    target: Option<HWND>,
    _pixels: PhysicalPixels,
}

impl Windows {
    pub(super) fn new() -> Result<Self, OverlayError> {
        let pixels = PhysicalPixels::enter().map_err(backend)?;
        unsafe {
            let class = WNDCLASSW {
                lpfnWndProc: Some(procedure),
                hInstance: GetModuleHandleW(null()),
                hCursor: LoadCursorW(null_mut(), IDC_ARROW),
                lpszClassName: CLASS,
                ..Default::default()
            };
            // One process-local class is shared by all HUD instances.
            if RegisterClassW(&class) == 0 && GetLastError() != ERROR_CLASS_ALREADY_EXISTS {
                return Err(OverlayError::Unavailable(
                    io::Error::last_os_error().to_string(),
                ));
            }
        }
        let pill = Layer::new(0, SURFACE_PILL, w!("Jarvis pill"))?;
        let menu = Layer::new(0, SURFACE_MENU, w!("Jarvis menu"))?;
        let settings = Layer::new(0, SURFACE_SETTINGS, w!("Jarvis settings"))?;
        // The drawing layer is WS_EX_TRANSPARENT (all clicks fall through) and covers the whole screen, so it
        // is deliberately NOT registered as one of Jarvis's own windows: that would make every click count as
        // a click on Jarvis. The X chip is a real, clickable window and is registered.
        let drawings = Layer::new(WS_EX_TRANSPARENT, SURFACE_DRAW, w!("Jarvis drawings"))?;
        let xchip = Layer::new(0, SURFACE_X, w!("Jarvis drawing x"))?;
        // Like the drawing layer: transparent to clicks and not registered as one of Jarvis's own windows.
        let fx = Layer::new(WS_EX_TRANSPARENT, SURFACE_FX, w!("Jarvis pointer"))?;
        // 1.6.20: edge glow strips, click-through, never in screenshots, never one of Jarvis's own windows.
        let mut edges = Vec::new();
        for _ in 0..4 {
            let edge = Layer::new(WS_EX_TRANSPARENT, SURFACE_EDGE, w!("Jarvis edge"))?;
            exclude_from_capture(edge.0);
            edges.push(edge);
        }
        for layer in [&pill, &menu, &settings, &xchip] {
            if unsafe { SetPropW(layer.0, PILL_PROPERTY, layer.0) } == 0 {
                return Err(backend(io::Error::last_os_error()));
            }
            crate::desktop::win32::register_overlay_window(layer.0);
        }
        // Tests take screenshots of the pill: JARVIS_OVERLAY_IN_SHOTS=1 leaves it capturable (and still
        // reports it as excluded, so the app does not hide it around its own captures).
        let excluded = crate::testhook::overlay_in_shots()
            || [&pill, &menu, &settings, &drawings, &xchip, &fx]
                .iter()
                .fold(true, |all, layer| exclude_from_capture(layer.0) & all);
        // The shortcut the person chose in Settings; if Windows refuses it, fall back to Ctrl+Space and say so.
        let wanted = crate::settings::load().shortcut();
        let mut shortcut = wanted;
        let mut hotkey = register(pill.0, wanted);
        let mut hotkey_note = None;
        // Joel 18 Dec 2026: Ctrl+Space was taken on his laptop and Jarvis just said so; now it falls through
        // every shortcut it knows and uses the first free one, and the pill says which.
        if !hotkey {
            for other in crate::settings::SHORTCUTS.into_iter().filter(|s| *s != wanted) {
                if register(pill.0, other) {
                    hotkey_note = Some(format!("{} is used by another app, so Jarvis is using {} instead.", wanted.label(), other.label()));
                    tracing::warn!(target: "jarvis::overlay", "{} is taken; using {}", wanted.label(), other.label());
                    shortcut = other;
                    hotkey = true;
                    break;
                }
            }
        }
        if !hotkey {
            hotkey_note = Some("Every Jarvis shortcut is used by another app. Tap the pill to talk instead.".to_string());
            tracing::warn!(
                target: "jarvis::overlay",
                "{} is already taken by another app: {}",
                shortcut.label(),
                io::Error::last_os_error()
            );
        }
        crate::testhook::log_always("hotkey", format!("{} ok={hotkey}", shortcut.key()));
        let mut summon_hotkey = false;
        sync_summon(pill.0, if hotkey { shortcut } else { Shortcut::CtrlSpace }, &mut summon_hotkey);
        super::tray::add(pill.0);
        let mute_ok = unsafe { RegisterHotKey(pill.0, HOTKEY_MUTE_ID, MOD_CONTROL | MOD_SHIFT | MOD_NOREPEAT, VK_M) } != 0;
        crate::testhook::log_always("mute_hotkey", format!("ok={mute_ok}"));
        Ok(Self {
            drawings,
            xchip,
            fx,
            edges,
            draw_wanted: false,
            pill,
            menu,
            settings,
            hotkey,
            box_hotkey: false,
            summon_hotkey,
            esc_hotkey: false,
            shortcut,
            hotkey_note,
            excluded,
            visible: false,
            target: None,
            _pixels: pixels,
        })
    }

    /// The drawing layer goes just behind the pill, so the pill is never covered by a drawing.
    fn show_drawings(&self) {
        unsafe {
            let mut at = RECT::default();
            GetWindowRect(self.drawings.0, &mut at);
            SetWindowPos(self.drawings.0, self.pill.0, at.left, at.top, 0, 0, SWP_NOSIZE | SWP_NOACTIVATE | SWP_SHOWWINDOW);
        }
    }

    fn focus_editor(&self) -> Result<(), OverlayError> {
        unsafe {
            if GetForegroundWindow() != self.pill.0 && SetForegroundWindow(self.pill.0) == 0 {
                return Err(OverlayError::Backend("SetForegroundWindow".into()));
            }
            SetFocus(self.pill.0);
            if GetFocus() != self.pill.0 {
                return Err(backend(io::Error::last_os_error()));
            }
        }
        Ok(())
    }
}

impl Surfaces for Windows {
    fn capture_excluded(&self) -> Result<bool, OverlayError> {
        Ok(self.excluded)
    }

    fn workspace(&self) -> Result<Rect, OverlayError> {
        gdi::workspace().map_err(backend)
    }

    fn pill_dock(&self) -> Result<Rect, OverlayError> {
        gdi::primary().map_err(backend)
    }

    fn draw(
        &mut self,
        canvas: Option<&Pixmap>,
        pill: &Pixmap,
        workspace: Rect,
        pill_bounds: Rect,
    ) -> Result<(), OverlayError> {
        // One window: annotations are not drawn in the voice build.
        let _ = (canvas, workspace);
        self.pill.draw(pill, pill_bounds)
    }

    fn set_visible(&mut self, visible: bool) -> Result<(), OverlayError> {
        if self.visible == visible {
            return Ok(());
        }
        let command = if visible { SW_SHOWNOACTIVATE } else { SW_HIDE };
        unsafe {
            ShowWindow(self.pill.0, command);
            if !visible {
                ShowWindow(self.menu.0, SW_HIDE);
                ShowWindow(self.settings.0, SW_HIDE);
                ShowWindow(self.drawings.0, SW_HIDE);
                ShowWindow(self.xchip.0, SW_HIDE);
                ShowWindow(self.fx.0, SW_HIDE);
            } else if self.draw_wanted {
                self.show_drawings();
            }
        }
        self.visible = visible;
        if !visible {
            // Without native exclusion, wait for the compositor before the
            // caller acquires the desktop DC for capture.
            let result = unsafe { DwmFlush() };
            if result < 0 {
                // A failed hide must not strand the HUD off screen.
                let _ = self.set_visible(true);
                return Err(OverlayError::Backend(format!("DwmFlush: {result:#x}")));
            }
        } else if self.target.is_some() {
            self.focus_editor()?;
        }
        Ok(())
    }

    fn set_editing(&mut self, editing: bool) -> Result<(), OverlayError> {
        if editing && self.target.is_none() {
            // The controller has now acknowledged BeginEdit by presenting
            // Editing. Earlier passive clicks never activate this window.
            self.target = Some(unsafe { GetForegroundWindow() });
            if self.visible
                && let Err(error) = self.focus_editor()
            {
                let _ = self.set_editing(false);
                return Err(error);
            }
        } else if !editing && let Some(target) = self.target.take() {
            PENDING.with_borrow_mut(|state| state.high_surrogate = None);
            unsafe {
                // If the user switched apps, honor that choice.
                if GetForegroundWindow() == self.pill.0
                    && IsWindow(target) != 0
                    && SetForegroundWindow(target) == 0
                {
                    return Err(OverlayError::Backend("SetForegroundWindow".into()));
                }
            }
        }
        Ok(())
    }

    fn poll(&mut self) -> Result<Vec<UiInput>, OverlayError> {
        let mut msg = MSG::default();
        unsafe {
            while PeekMessageW(&mut msg, null_mut(), 0, 0, PM_REMOVE) != 0 {
                if msg.message == WM_QUIT {
                    return Err(OverlayError::Unavailable("WM_QUIT".into()));
                }
                TranslateMessage(&msg);
                DispatchMessageW(&msg);
            }
        }
        let mut inputs = PENDING.with_borrow_mut(|state| std::mem::take(&mut state.inputs));
        if self.visible && self.target.is_some() && unsafe { GetFocus() } != self.pill.0 {
            self.set_editing(false)?;
            inputs.push(UiInput::FocusLost);
        }
        Ok(inputs)
    }

    fn pointer(&self) -> Option<Pointer> {
        let mut at = POINT::default();
        if unsafe { GetCursorPos(&mut at) } == 0 {
            return None;
        }
        Some(Pointer {
            x: at.x,
            y: at.y,
            left_down: unsafe { GetAsyncKeyState(i32::from(VK_LBUTTON)) } < 0,
        })
    }

    fn work_area_at(&self, x: i32, y: i32) -> Result<Rect, OverlayError> {
        gdi::work_area_at(x, y).map_err(backend)
    }

    fn show_menu(&mut self, image: &Pixmap, bounds: Rect) -> Result<(), OverlayError> {
        self.menu.draw(image, bounds)?;
        self.menu.show(bounds);
        Ok(())
    }

    fn hide_menu(&mut self) -> Result<(), OverlayError> {
        unsafe { ShowWindow(self.menu.0, SW_HIDE) };
        Ok(())
    }

    fn show_settings(&mut self, image: &Pixmap, bounds: Rect) -> Result<(), OverlayError> {
        self.settings.draw(image, bounds)?;
        self.settings.show(bounds);
        Ok(())
    }

    fn hide_settings(&mut self) -> Result<(), OverlayError> {
        unsafe { ShowWindow(self.settings.0, SW_HIDE) };
        Ok(())
    }

    fn draw_drawings(&mut self, image: Option<&Pixmap>, workspace: Rect) -> Result<(), OverlayError> {
        match image {
            Some(image) => {
                self.drawings.draw(image, workspace)?;
                self.draw_wanted = true;
                if self.visible {
                    self.show_drawings();
                }
            }
            None => {
                self.draw_wanted = false;
                unsafe { ShowWindow(self.drawings.0, SW_HIDE) };
            }
        }
        Ok(())
    }

    fn show_x(&mut self, image: &Pixmap, bounds: Rect) -> Result<(), OverlayError> {
        self.xchip.draw(image, bounds)?;
        self.xchip.show(bounds);
        Ok(())
    }

    fn edge_glow(&mut self, strips: &[(Pixmap, Rect)]) -> Result<(), OverlayError> {
        for (i, edge) in self.edges.iter().enumerate() {
            match strips.get(i) {
                Some((image, bounds)) => {
                    edge.draw(image, *bounds)?;
                    edge.show(*bounds);
                }
                None => unsafe {
                    ShowWindow(edge.0, SW_HIDE);
                },
            }
        }
        Ok(())
    }

    fn hide_x(&mut self) -> Result<(), OverlayError> {
        unsafe { ShowWindow(self.xchip.0, SW_HIDE) };
        Ok(())
    }

    fn draw_pointer(&mut self, image: Option<(&Pixmap, Rect)>) -> Result<(), OverlayError> {
        match image {
            Some((image, bounds)) => {
                self.fx.draw(image, bounds)?;
                self.fx.show(bounds);
            }
            None => unsafe {
                ShowWindow(self.fx.0, SW_HIDE);
            },
        }
        Ok(())
    }

    fn hotkey_registered(&self) -> bool {
        self.hotkey
    }

    fn set_box_hotkey(&mut self, on: bool) -> Result<(), OverlayError> {
        if on == self.box_hotkey {
            return Ok(());
        }
        if on {
            let ok = unsafe { RegisterHotKey(self.pill.0, HOTKEY_MODE_ID, MOD_CONTROL | MOD_NOREPEAT, VK_D) } != 0;
            if !ok {
                return Err(backend(io::Error::last_os_error()));
            }
        } else {
            unsafe { UnregisterHotKey(self.pill.0, HOTKEY_MODE_ID) };
        }
        self.box_hotkey = on;
        crate::testhook::log_always("box_hotkey", if on { "on" } else { "off" });
        Ok(())
    }

    fn set_esc_hotkey(&mut self, on: bool) -> Result<(), OverlayError> {
        super::ESC_WANTED.store(on, std::sync::atomic::Ordering::SeqCst);
        if on == self.esc_hotkey {
            return Ok(());
        }
        if on {
            // Another app holding Escape globally is not an error worth stopping for: Jarvis just keeps "dismiss Jarvis".
            self.esc_hotkey = unsafe { RegisterHotKey(self.pill.0, HOTKEY_ESC_ID, MOD_NOREPEAT, VK_ESC) } != 0;
        } else {
            unsafe { UnregisterHotKey(self.pill.0, HOTKEY_ESC_ID) };
            self.esc_hotkey = false;
        }
        crate::testhook::log_always("esc_hotkey", if self.esc_hotkey { "on" } else { "off" });
        Ok(())
    }

    fn set_shortcut(&mut self, shortcut: Shortcut) -> Result<(), String> {
        if shortcut == self.shortcut && self.hotkey {
            return Ok(());
        }
        if self.hotkey {
            unsafe { UnregisterHotKey(self.pill.0, HOTKEY_ID) };
        }
        if shortcut == Shortcut::CtrlShiftSpace {
            // Free Ctrl+Shift+Space for the Settings shortcut itself.
            sync_summon(self.pill.0, shortcut, &mut self.summon_hotkey);
        }
        if register(self.pill.0, shortcut) {
            self.hotkey = true;
            self.shortcut = shortcut;
            sync_summon(self.pill.0, shortcut, &mut self.summon_hotkey);
            self.hotkey_note = None;
            crate::testhook::log_always("hotkey", format!("{} ok=true", shortcut.key()));
            return Ok(());
        }
        // Windows refused it: put the old one back.
        self.hotkey = register(self.pill.0, self.shortcut);
        sync_summon(self.pill.0, self.shortcut, &mut self.summon_hotkey);
        crate::testhook::log_always("hotkey", format!("{} ok=false kept={}", shortcut.key(), self.shortcut.key()));
        Err(format!("{} is used by another app, so Jarvis kept {}.", shortcut.label(), self.shortcut.label()))
    }

    fn active_shortcut(&self, _saved: Shortcut) -> Shortcut {
        self.shortcut
    }

    fn hotkey_note(&self) -> Option<String> {
        self.hotkey_note.clone()
    }

    fn focus_settings(&mut self, on: bool) -> Result<(), OverlayError> {
        unsafe {
            if on {
                SetForegroundWindow(self.settings.0);
                SetFocus(self.settings.0);
            } else if GetFocus() == self.settings.0 {
                SetFocus(null_mut());
            }
        }
        Ok(())
    }
}

impl Drop for Windows {
    fn drop(&mut self) {
        let _ = self.set_editing(false);
        let _ = self.set_box_hotkey(false);
        if self.hotkey {
            unsafe { UnregisterHotKey(self.pill.0, HOTKEY_ID) };
        }
        let _ = self.set_esc_hotkey(false);
        if self.summon_hotkey {
            unsafe { UnregisterHotKey(self.pill.0, HOTKEY_SUMMON_ID) };
        }
        unsafe { UnregisterHotKey(self.pill.0, HOTKEY_MUTE_ID) };
        super::tray::remove(self.pill.0);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn editor_decodes_surrogate_pairs_and_control_characters() {
        let mut state = Pending::default();
        for unit in "字🌊\u{8}\r\u{1b}".encode_utf16() {
            state.character(unit);
        }
        assert!(matches!(state.inputs.as_slice(), [
            UiInput::Text(a), UiInput::Text(b), UiInput::Backspace, UiInput::Enter, UiInput::Escape
        ] if a == "字" && b == "🌊"));
    }
}
