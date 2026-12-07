//! A native child window that mpv draws into (`wid`), kept over a GPUI
//! element. See ADR 0001.

use std::cell::Cell;
use std::ffi::c_void;

use anyhow::{Result, bail};
use gpui_kit::{Bounds, Pixels, Window};
use raw_window_handle::{HasWindowHandle, RawWindowHandle};

type Hwnd = *mut c_void;

const WS_CHILD: u32 = 0x4000_0000;
const WS_VISIBLE: u32 = 0x1000_0000;
const WS_CLIPSIBLINGS: u32 = 0x0400_0000;
const WS_DISABLED: u32 = 0x0800_0000;
const SWP_NOZORDER: u32 = 0x0004;
const SWP_NOACTIVATE: u32 = 0x0010;

#[link(name = "user32")]
unsafe extern "system" {
    fn CreateWindowExW(
        ex_style: u32,
        class: *const u16,
        title: *const u16,
        style: u32,
        x: i32,
        y: i32,
        w: i32,
        h: i32,
        parent: Hwnd,
        menu: *mut c_void,
        instance: *mut c_void,
        param: *mut c_void,
    ) -> Hwnd;
    fn SetWindowPos(hwnd: Hwnd, after: Hwnd, x: i32, y: i32, w: i32, h: i32, flags: u32) -> i32;
    fn DestroyWindow(hwnd: Hwnd) -> i32;
}

/// `(x, y, width, height)` in physical pixels of the parent's client area.
type PhysicalRect = (i32, i32, i32, i32);

pub struct ChildWindow {
    hwnd: Hwnd,
    last: Cell<PhysicalRect>,
}

impl ChildWindow {
    /// Creates an empty child of `window`, initially 1×1 at the origin.
    pub fn new(window: &Window) -> Result<Self> {
        let handle = HasWindowHandle::window_handle(window)
            .map_err(|e| anyhow::anyhow!("handle de la ventana: {e:?}"))?;
        let parent = match handle.as_raw() {
            RawWindowHandle::Win32(h) => h.hwnd.get() as Hwnd,
            other => bail!("ventana no soportada: {other:?}"),
        };
        let class: Vec<u16> = "STATIC\0".encode_utf16().collect();
        // Disabled so mouse input falls through to GPUI around it.
        // SAFETY: valid parent HWND and NUL-terminated class name.
        let hwnd = unsafe {
            CreateWindowExW(
                0,
                class.as_ptr(),
                std::ptr::null(),
                WS_CHILD | WS_VISIBLE | WS_CLIPSIBLINGS | WS_DISABLED,
                0,
                0,
                1,
                1,
                parent,
                std::ptr::null_mut(),
                std::ptr::null_mut(),
                std::ptr::null_mut(),
            )
        };
        if hwnd.is_null() {
            bail!("CreateWindowExW falló");
        }
        Ok(Self {
            hwnd,
            last: Cell::new((0, 0, 0, 0)),
        })
    }

    /// The HWND as an integer, the form mpv's `wid` option takes.
    pub fn id(&self) -> isize {
        self.hwnd as isize
    }

    /// Moves the child over `bounds` (logical pixels of the parent window).
    pub fn place(&self, bounds: Bounds<Pixels>, scale: f32) {
        let rect = (
            (f32::from(bounds.origin.x) * scale).round() as i32,
            (f32::from(bounds.origin.y) * scale).round() as i32,
            (f32::from(bounds.size.width) * scale).round() as i32,
            (f32::from(bounds.size.height) * scale).round() as i32,
        );
        if self.last.get() == rect {
            return;
        }
        self.last.set(rect);
        let (x, y, w, h) = rect;
        // SAFETY: hwnd is a live child window owned by this struct.
        unsafe {
            SetWindowPos(
                self.hwnd,
                std::ptr::null_mut(),
                x,
                y,
                w,
                h,
                SWP_NOZORDER | SWP_NOACTIVATE,
            );
        }
    }
}

impl Drop for ChildWindow {
    fn drop(&mut self) {
        // SAFETY: we created this window and destroy it once.
        unsafe { DestroyWindow(self.hwnd) };
    }
}
