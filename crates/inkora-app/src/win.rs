//! Windows shell integration for work that runs while the user is elsewhere:
//! progress on the taskbar button and a flash when it finishes.

use gpui_kit::Window;
use raw_window_handle::{HasWindowHandle, RawWindowHandle};
use windows::Win32::Foundation::HWND;
use windows::Win32::System::Com::{CLSCTX_INPROC_SERVER, CoCreateInstance};
use windows::Win32::UI::Shell::{ITaskbarList3, TBPF_NOPROGRESS, TBPF_NORMAL, TaskbarList};
use windows::Win32::UI::WindowsAndMessaging::{
    FLASHW_ALL, FLASHW_TIMERNOFG, FLASHWINFO, FlashWindowEx,
};

pub fn hwnd(window: &Window) -> Option<HWND> {
    let handle = HasWindowHandle::window_handle(window).ok()?;
    match handle.as_raw() {
        RawWindowHandle::Win32(h) => Some(HWND(h.hwnd.get() as *mut _)),
        _ => None,
    }
}

/// The progress bar drawn on the app's taskbar button.
pub struct Taskbar {
    list: Option<ITaskbarList3>,
    shown: Option<u32>,
}

impl Taskbar {
    pub fn new() -> Self {
        // SAFETY: COM is initialized on the UI thread by GPUI (OLE drag and drop).
        let list: Option<ITaskbarList3> =
            unsafe { CoCreateInstance(&TaskbarList, None, CLSCTX_INPROC_SERVER) }
                .ok()
                .filter(|l: &ITaskbarList3| unsafe { l.HrInit() }.is_ok());
        if list.is_none() {
            tracing::warn!("taskbar progress unavailable");
        }
        Self { list, shown: None }
    }

    /// `Some(0..=1)` shows the bar, `None` hides it.
    pub fn set(&mut self, window: &Window, fraction: Option<f32>) {
        let permille = fraction.map(|f| (f.clamp(0.0, 1.0) * 1000.0) as u32);
        if permille == self.shown {
            return;
        }
        self.shown = permille;
        let (Some(list), Some(hwnd)) = (&self.list, hwnd(window)) else {
            return;
        };
        // SAFETY: valid COM object and window handle.
        unsafe {
            let _ = match permille {
                Some(p) => list
                    .SetProgressState(hwnd, TBPF_NORMAL)
                    .and_then(|()| list.SetProgressValue(hwnd, u64::from(p), 1000)),
                None => list.SetProgressState(hwnd, TBPF_NOPROGRESS),
            };
        }
    }
}

/// Flashes the taskbar button until the window is focused, to say that
/// background work finished.
pub fn flash(window: &Window) {
    let Some(hwnd) = hwnd(window) else { return };
    let info = FLASHWINFO {
        cbSize: size_of::<FLASHWINFO>() as u32,
        hwnd,
        dwFlags: FLASHW_ALL | FLASHW_TIMERNOFG,
        uCount: 3,
        dwTimeout: 0,
    };
    // SAFETY: valid window handle and a fully initialized struct.
    unsafe {
        let _ = FlashWindowEx(&info);
    }
}
