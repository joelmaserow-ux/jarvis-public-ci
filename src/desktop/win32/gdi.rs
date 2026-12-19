//! Win32 resources used by both screen capture and layered windows.

use std::io;
use std::ptr::null_mut;

use windows_sys::Win32::{
    Foundation::POINT,
    Graphics::Gdi::*,
    UI::{HiDpi::*, WindowsAndMessaging::*},
};

use super::{Rect, RgbaImage};

// Tokio workers can be reused for unrelated code. Never change the process
// DPI policy or leave a different awareness context on the calling thread.
pub(crate) struct PhysicalPixels(DPI_AWARENESS_CONTEXT);

impl PhysicalPixels {
    pub(crate) fn enter() -> io::Result<Self> {
        let previous =
            unsafe { SetThreadDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2) };
        if previous.is_null() {
            return Err(io::Error::last_os_error());
        }
        Ok(Self(previous))
    }
}

impl Drop for PhysicalPixels {
    fn drop(&mut self) {
        unsafe { SetThreadDpiAwarenessContext(self.0) };
    }
}

pub(crate) fn workspace() -> io::Result<Rect> {
    let _pixels = PhysicalPixels::enter()?;
    unsafe {
        let width = GetSystemMetrics(SM_CXVIRTUALSCREEN);
        let height = GetSystemMetrics(SM_CYVIRTUALSCREEN);
        if width <= 0 || height <= 0 {
            return Err(io::Error::other(
                "GetSystemMetrics(SM_CXVIRTUALSCREEN/SM_CYVIRTUALSCREEN)",
            ));
        }
        Ok(Rect {
            x: GetSystemMetrics(SM_XVIRTUALSCREEN),
            y: GetSystemMetrics(SM_YVIRTUALSCREEN),
            width: width as u32,
            height: height as u32,
        })
    }
}

/// The primary display, whose top-left corner is the virtual-desktop
/// origin. The Pill docks here rather than in the virtual-desktop union.
pub(crate) fn primary() -> io::Result<Rect> {
    let _pixels = PhysicalPixels::enter()?;
    unsafe {
        let width = GetSystemMetrics(SM_CXSCREEN);
        let height = GetSystemMetrics(SM_CYSCREEN);
        if width <= 0 || height <= 0 {
            return Err(io::Error::other(
                "GetSystemMetrics(SM_CXSCREEN/SM_CYSCREEN)",
            ));
        }
        Ok(Rect {
            x: 0,
            y: 0,
            width: width as u32,
            height: height as u32,
        })
    }
}

/// The work area (display minus taskbar) of the display nearest a point. Menus open inside it.
pub(crate) fn work_area_at(x: i32, y: i32) -> io::Result<Rect> {
    let _pixels = PhysicalPixels::enter()?;
    unsafe {
        let monitor = MonitorFromPoint(POINT { x, y }, MONITOR_DEFAULTTONEAREST);
        let mut info = MONITORINFO {
            cbSize: size_of::<MONITORINFO>() as u32,
            ..Default::default()
        };
        if GetMonitorInfoW(monitor, &mut info) == 0 {
            return Err(io::Error::last_os_error());
        }
        let work = info.rcWork;
        Ok(Rect {
            x: work.left,
            y: work.top,
            width: work.right.saturating_sub(work.left).max(1) as u32,
            height: work.bottom.saturating_sub(work.top).max(1) as u32,
        })
    }
}

// A 32-bit top-down DIB has one tightly packed row per scanline. The screen
// and memory contexts and selected bitmap are all local to the owning thread.
pub(crate) struct Dib {
    screen: HDC,
    dc: HDC,
    bitmap: HBITMAP,
    previous: HGDIOBJ,
    bits: *mut u8,
    len: usize,
}

impl Dib {
    pub(crate) fn new(width: u32, height: u32) -> io::Result<Self> {
        let len = width
            .checked_mul(height)
            .and_then(|pixels| pixels.checked_mul(4))
            .filter(|&len| len > 0 && len <= i32::MAX as u32)
            .ok_or_else(|| io::Error::other("Invalid DIB size"))?;
        let info = BITMAPINFO {
            bmiHeader: BITMAPINFOHEADER {
                biSize: size_of::<BITMAPINFOHEADER>() as u32,
                biWidth: width as i32,
                biHeight: -(height as i32),
                biPlanes: 1,
                biBitCount: 32,
                biCompression: BI_RGB,
                ..Default::default()
            },
            ..Default::default()
        };
        unsafe {
            let mut dib = Self {
                screen: GetDC(null_mut()),
                dc: null_mut(),
                bitmap: null_mut(),
                previous: null_mut(),
                bits: null_mut(),
                len: len as usize,
            };
            if dib.screen.is_null() {
                return Err(io::Error::last_os_error());
            }
            dib.dc = CreateCompatibleDC(dib.screen);
            if dib.dc.is_null() {
                return Err(io::Error::last_os_error());
            }
            let mut bits = null_mut();
            dib.bitmap =
                CreateDIBSection(dib.screen, &info, DIB_RGB_COLORS, &mut bits, null_mut(), 0);
            if dib.bitmap.is_null() || bits.is_null() {
                return Err(io::Error::last_os_error());
            }
            dib.bits = bits.cast();
            dib.previous = SelectObject(dib.dc, dib.bitmap);
            if dib.previous.is_null() {
                return Err(io::Error::last_os_error());
            }
            Ok(dib)
        }
    }

    /// Copy tiny-skia's premultiplied RGBA into GDI's premultiplied BGRA.
    pub(crate) fn upload(&mut self, rgba: &[u8]) -> io::Result<HDC> {
        if rgba.len() != self.len {
            return Err(io::Error::other("DIB dimensions do not match the surface"));
        }
        unsafe {
            std::ptr::copy_nonoverlapping(rgba.as_ptr(), self.bits, self.len);
            for pixel in std::slice::from_raw_parts_mut(self.bits, self.len)
                .as_chunks_mut::<4>()
                .0
            {
                pixel.swap(0, 2);
            }
        }
        Ok(self.dc)
    }

    pub(super) fn capture(bounds: Rect) -> io::Result<RgbaImage> {
        let _pixels = PhysicalPixels::enter()?;
        Self::new(bounds.width, bounds.height)?.grab(bounds)
    }

    /// BitBlt the screen region into this DIB and copy it out as RGBA. The DIB must have been made for `bounds`' size.
    pub(super) fn grab(&self, bounds: Rect) -> io::Result<RgbaImage> {
        if self.len != bounds.width as usize * bounds.height as usize * 4 {
            return Err(io::Error::other("DIB dimensions do not match the region"));
        }
        let mut data = unsafe {
            if BitBlt(
                self.dc,
                0,
                0,
                bounds.width as i32,
                bounds.height as i32,
                self.screen,
                bounds.x,
                bounds.y,
                SRCCOPY | CAPTUREBLT,
            ) == 0
                || GdiFlush() == 0
            {
                return Err(io::Error::last_os_error());
            }
            // GdiFlush guarantees the blit is complete before CPU access.
            std::slice::from_raw_parts(self.bits, self.len).to_vec()
        };
        for pixel in data.as_chunks_mut::<4>().0 {
            pixel.swap(0, 2);
            pixel[3] = 255;
        }
        RgbaImage::from_raw(bounds.width, bounds.height, data)
            .ok_or_else(|| io::Error::other("Invalid DIB dimensions"))
    }
}

/// The ring's BitBlt source (1.5.8): one DIB reused for every grab while the region keeps its size, instead of a new
/// DIB, DC and screen DC per capture. Lives on the capture thread only.
pub(crate) struct DibSource {
    dib: Option<(Dib, (u32, u32))>,
}

impl DibSource {
    pub(crate) fn new() -> Self {
        Self { dib: None }
    }
}

impl crate::desktop::ring::FrameSource for DibSource {
    fn name(&self) -> &'static str {
        "bitblt"
    }

    fn grab(&mut self, bounds: Rect) -> io::Result<RgbaImage> {
        let _pixels = PhysicalPixels::enter()?;
        let size = (bounds.width, bounds.height);
        if self.dib.as_ref().is_none_or(|(_, s)| *s != size) {
            self.dib = Some((Dib::new(size.0, size.1)?, size));
        }
        self.dib.as_ref().unwrap().0.grab(bounds)
    }
}

impl Drop for Dib {
    fn drop(&mut self) {
        unsafe {
            if !self.previous.is_null() {
                SelectObject(self.dc, self.previous);
            }
            if !self.bitmap.is_null() {
                DeleteObject(self.bitmap);
            }
            if !self.dc.is_null() {
                DeleteDC(self.dc);
            }
            if !self.screen.is_null() {
                ReleaseDC(null_mut(), self.screen);
            }
        }
    }
}
