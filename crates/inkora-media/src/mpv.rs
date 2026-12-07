//! Minimal libmpv client binding, loaded at runtime with `libloading`.
//!
//! Loading the DLL dynamically means no import library is needed for MSVC
//! and the app can explain what is missing instead of failing to start.
//! Only the client API is bound: the player draws into a native window
//! (`wid`), see ADR 0001. The software render API lives in spike S1.

use std::ffi::{CStr, CString, c_char, c_double, c_int, c_void};
use std::path::Path;
use std::ptr;

use anyhow::{Context, Result, bail};
use libloading::Library;

const FORMAT_FLAG: c_int = 3;
const FORMAT_DOUBLE: c_int = 5;

const EVENT_NONE: c_int = 0;
const EVENT_SHUTDOWN: c_int = 1;
const EVENT_END_FILE: c_int = 7;
const EVENT_FILE_LOADED: c_int = 8;
const END_FILE_REASON_ERROR: c_int = 4;

type Handle = *mut c_void;

#[repr(C)]
struct RawEvent {
    event_id: c_int,
    error: c_int,
    reply_userdata: u64,
    data: *mut c_void,
}

#[repr(C)]
struct RawEndFile {
    reason: c_int,
    error: c_int,
}

struct Api {
    create: unsafe extern "C" fn() -> Handle,
    initialize: unsafe extern "C" fn(Handle) -> c_int,
    set_option_string: unsafe extern "C" fn(Handle, *const c_char, *const c_char) -> c_int,
    command: unsafe extern "C" fn(Handle, *const *const c_char) -> c_int,
    get_property: unsafe extern "C" fn(Handle, *const c_char, c_int, *mut c_void) -> c_int,
    set_property: unsafe extern "C" fn(Handle, *const c_char, c_int, *mut c_void) -> c_int,
    wait_event: unsafe extern "C" fn(Handle, c_double) -> *mut RawEvent,
    terminate_destroy: unsafe extern "C" fn(Handle),
    error_string: unsafe extern "C" fn(c_int) -> *const c_char,
    _lib: Library,
}

impl Api {
    fn load(dll: &Path) -> Result<Self> {
        // SAFETY: loading libmpv runs no unexpected initializers; the symbol
        // signatures below match client.h of API version 2.x.
        unsafe {
            let lib = Library::new(dll).with_context(|| format!("cargando {}", dll.display()))?;
            macro_rules! sym {
                ($name:literal) => {
                    *lib.get(concat!($name, "\0").as_bytes())
                        .with_context(|| format!("símbolo {}", $name))?
                };
            }
            Ok(Self {
                create: sym!("mpv_create"),
                initialize: sym!("mpv_initialize"),
                set_option_string: sym!("mpv_set_option_string"),
                command: sym!("mpv_command"),
                get_property: sym!("mpv_get_property"),
                set_property: sym!("mpv_set_property"),
                wait_event: sym!("mpv_wait_event"),
                terminate_destroy: sym!("mpv_terminate_destroy"),
                error_string: sym!("mpv_error_string"),
                _lib: lib,
            })
        }
    }

    fn error_text(&self, code: c_int) -> String {
        // SAFETY: mpv_error_string returns a static string for any code.
        unsafe { CStr::from_ptr((self.error_string)(code)) }
            .to_string_lossy()
            .into_owned()
    }

    fn check(&self, code: c_int, what: &str) -> Result<()> {
        if code >= 0 {
            return Ok(());
        }
        bail!("{what}: {}", self.error_text(code))
    }
}

/// Events the player cares about.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum MpvEvent {
    FileLoaded,
    /// Playback of the file ended; `error` is set when it failed to load or decode.
    EndFile {
        error: Option<String>,
    },
    Shutdown,
}

/// An mpv player core.
pub struct Mpv {
    api: Api,
    handle: Handle,
}

// SAFETY: libmpv client handles may be used from any thread. `next_event` must
// only be called from one thread at a time, which `&mut self` guarantees.
unsafe impl Send for Mpv {}

impl Mpv {
    /// `options` are applied before `mpv_initialize` (e.g. `wid`, `hwdec`).
    pub fn new(dll: &Path, options: &[(&str, &str)]) -> Result<Self> {
        let api = Api::load(dll)?;
        // SAFETY: plain constructor.
        let handle = unsafe { (api.create)() };
        if handle.is_null() {
            bail!("mpv_create devolvió null");
        }
        let mpv = Self { api, handle };
        for (k, v) in options {
            let (ck, cv) = (CString::new(*k)?, CString::new(*v)?);
            // SAFETY: valid handle and NUL-terminated strings.
            let code = unsafe { (mpv.api.set_option_string)(mpv.handle, ck.as_ptr(), cv.as_ptr()) };
            mpv.api.check(code, &format!("opción {k}={v}"))?;
        }
        // SAFETY: valid handle, called once.
        let code = unsafe { (mpv.api.initialize)(mpv.handle) };
        mpv.api.check(code, "mpv_initialize")?;
        Ok(mpv)
    }

    pub fn command(&self, args: &[&str]) -> Result<()> {
        let owned: Vec<CString> = args
            .iter()
            .map(|a| CString::new(*a))
            .collect::<Result<_, _>>()?;
        let mut ptrs: Vec<*const c_char> = owned.iter().map(|c| c.as_ptr()).collect();
        ptrs.push(ptr::null());
        // SAFETY: NULL-terminated array of valid C strings that outlive the call.
        let code = unsafe { (self.api.command)(self.handle, ptrs.as_ptr()) };
        self.api.check(code, &format!("comando {args:?}"))
    }

    pub fn get_f64(&self, name: &str) -> Option<f64> {
        let name = CString::new(name).ok()?;
        let mut out = 0f64;
        // SAFETY: FORMAT_DOUBLE writes one f64 into `out`.
        let code = unsafe {
            (self.api.get_property)(
                self.handle,
                name.as_ptr(),
                FORMAT_DOUBLE,
                (&raw mut out).cast(),
            )
        };
        (code >= 0).then_some(out)
    }

    pub fn get_flag(&self, name: &str) -> Option<bool> {
        let name = CString::new(name).ok()?;
        let mut out: c_int = 0;
        // SAFETY: FORMAT_FLAG writes one int into `out`.
        let code = unsafe {
            (self.api.get_property)(
                self.handle,
                name.as_ptr(),
                FORMAT_FLAG,
                (&raw mut out).cast(),
            )
        };
        (code >= 0).then_some(out != 0)
    }

    pub fn set_flag(&self, name: &str, value: bool) -> Result<()> {
        let cname = CString::new(name)?;
        let mut v: c_int = value.into();
        // SAFETY: FORMAT_FLAG reads one int from `v`.
        let code = unsafe {
            (self.api.set_property)(
                self.handle,
                cname.as_ptr(),
                FORMAT_FLAG,
                (&raw mut v).cast(),
            )
        };
        self.api.check(code, name)
    }

    pub fn set_f64(&self, name: &str, value: f64) -> Result<()> {
        let cname = CString::new(name)?;
        let mut v = value;
        // SAFETY: FORMAT_DOUBLE reads one f64 from `v`.
        let code = unsafe {
            (self.api.set_property)(
                self.handle,
                cname.as_ptr(),
                FORMAT_DOUBLE,
                (&raw mut v).cast(),
            )
        };
        self.api.check(code, name)
    }

    /// Next pending event without blocking, skipping ones we don't use.
    pub fn next_event(&mut self) -> Option<MpvEvent> {
        loop {
            // SAFETY: valid handle; the returned event stays valid until the
            // next wait_event call, and we copy what we need before that.
            let ev = unsafe { &*(self.api.wait_event)(self.handle, 0.0) };
            match ev.event_id {
                EVENT_NONE => return None,
                EVENT_SHUTDOWN => return Some(MpvEvent::Shutdown),
                EVENT_FILE_LOADED => return Some(MpvEvent::FileLoaded),
                EVENT_END_FILE => {
                    // SAFETY: END_FILE events carry an mpv_event_end_file.
                    let end = unsafe { &*(ev.data as *const RawEndFile) };
                    let error = (end.reason == END_FILE_REASON_ERROR)
                        .then(|| self.api.error_text(end.error));
                    return Some(MpvEvent::EndFile { error });
                }
                _ => continue,
            }
        }
    }
}

impl Drop for Mpv {
    fn drop(&mut self) {
        // SAFETY: the handle is valid and not used after this.
        unsafe { (self.api.terminate_destroy)(self.handle) }
    }
}
