//! A native child window for mpv's `wid` output, kept over a GPUI element.

use std::ffi::c_void;

use anyhow::{Result, bail};
use gpui_kit::Window;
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

pub fn parent_hwnd(window: &Window) -> Result<Hwnd> {
    let handle = HasWindowHandle::window_handle(window)
        .map_err(|e| anyhow::anyhow!("window handle: {e:?}"))?;
    match handle.as_raw() {
        RawWindowHandle::Win32(h) => Ok(h.hwnd.get() as Hwnd),
        other => bail!("unsupported window handle {other:?}"),
    }
}

pub struct ChildWindow {
    hwnd: Hwnd,
    last: std::cell::Cell<(i32, i32, i32, i32)>,
}

impl ChildWindow {
    pub fn new(parent: Hwnd) -> Result<Self> {
        let class: Vec<u16> = "STATIC\0".encode_utf16().collect();
        // Disabled so mouse input falls through to GPUI's handling around it.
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
            bail!("CreateWindowExW failed");
        }
        Ok(Self {
            hwnd,
            last: std::cell::Cell::new((0, 0, 0, 0)),
        })
    }

    pub fn hwnd_string(&self) -> String {
        (self.hwnd as isize).to_string()
    }

    /// Moves the child over `(x, y, w, h)` in physical client pixels.
    pub fn place(&self, rect: (i32, i32, i32, i32)) {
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
