//! Minimal libmpv binding, loaded at runtime with `libloading`.
//!
//! Loading the DLL dynamically means no import library is needed for MSVC
//! and the app can report a clear error if `libmpv-2.dll` is missing.

use std::ffi::{CStr, CString, c_char, c_int, c_void};
use std::path::Path;
use std::ptr;
use std::sync::Arc;

use anyhow::{Context, Result, bail};
use libloading::Library;

#[repr(C)]
struct RenderParam {
    kind: c_int,
    data: *mut c_void,
}

const RENDER_PARAM_INVALID: c_int = 0;
const RENDER_PARAM_API_TYPE: c_int = 1;
const RENDER_PARAM_SW_SIZE: c_int = 17;
const RENDER_PARAM_SW_FORMAT: c_int = 18;
const RENDER_PARAM_SW_STRIDE: c_int = 19;
const RENDER_PARAM_SW_POINTER: c_int = 20;
pub const RENDER_UPDATE_FRAME: u64 = 1;

const FORMAT_DOUBLE: c_int = 5;
const FORMAT_FLAG: c_int = 3;

type Handle = *mut c_void;
type RenderCtx = *mut c_void;
type UpdateCb = unsafe extern "C" fn(*mut c_void);

struct Api {
    create: unsafe extern "C" fn() -> Handle,
    initialize: unsafe extern "C" fn(Handle) -> c_int,
    set_option_string: unsafe extern "C" fn(Handle, *const c_char, *const c_char) -> c_int,
    command: unsafe extern "C" fn(Handle, *const *const c_char) -> c_int,
    get_property: unsafe extern "C" fn(Handle, *const c_char, c_int, *mut c_void) -> c_int,
    set_property: unsafe extern "C" fn(Handle, *const c_char, c_int, *mut c_void) -> c_int,
    terminate_destroy: unsafe extern "C" fn(Handle),
    error_string: unsafe extern "C" fn(c_int) -> *const c_char,
    render_create: unsafe extern "C" fn(*mut RenderCtx, Handle, *mut RenderParam) -> c_int,
    render_set_update_callback: unsafe extern "C" fn(RenderCtx, Option<UpdateCb>, *mut c_void),
    render_update: unsafe extern "C" fn(RenderCtx) -> u64,
    render_render: unsafe extern "C" fn(RenderCtx, *mut RenderParam) -> c_int,
    render_free: unsafe extern "C" fn(RenderCtx),
    _lib: Library,
}

impl Api {
    fn load(dll: &Path) -> Result<Self> {
        // SAFETY: loading libmpv runs no unexpected initializers; the symbol
        // signatures below match client.h / render.h of API version 2.x.
        unsafe {
            let lib = Library::new(dll).with_context(|| format!("loading {}", dll.display()))?;
            macro_rules! sym {
                ($name:literal) => {
                    *lib.get(concat!($name, "\0").as_bytes())
                        .with_context(|| format!("symbol {}", $name))?
                };
            }
            Ok(Self {
                create: sym!("mpv_create"),
                initialize: sym!("mpv_initialize"),
                set_option_string: sym!("mpv_set_option_string"),
                command: sym!("mpv_command"),
                get_property: sym!("mpv_get_property"),
                set_property: sym!("mpv_set_property"),
                terminate_destroy: sym!("mpv_terminate_destroy"),
                error_string: sym!("mpv_error_string"),
                render_create: sym!("mpv_render_context_create"),
                render_set_update_callback: sym!("mpv_render_context_set_update_callback"),
                render_update: sym!("mpv_render_context_update"),
                render_render: sym!("mpv_render_context_render"),
                render_free: sym!("mpv_render_context_free"),
                _lib: lib,
            })
        }
    }

    fn check(&self, code: c_int, what: &str) -> Result<()> {
        if code >= 0 {
            return Ok(());
        }
        // SAFETY: mpv_error_string returns a static string for any code.
        let msg = unsafe { CStr::from_ptr((self.error_string)(code)) };
        bail!("{what}: {}", msg.to_string_lossy())
    }
}

/// An mpv player core. Thread-safe per libmpv's client API rules.
pub struct Mpv {
    api: Arc<Api>,
    handle: Handle,
}

// SAFETY: libmpv client handles may be used from any thread.
unsafe impl Send for Mpv {}
unsafe impl Sync for Mpv {}

impl Mpv {
    /// `options` are applied before `mpv_initialize` (e.g. `vo`, `wid`, `hwdec`).
    pub fn new(dll: &Path, options: &[(&str, &str)]) -> Result<Self> {
        let api = Arc::new(Api::load(dll)?);
        // SAFETY: plain constructor.
        let handle = unsafe { (api.create)() };
        if handle.is_null() {
            bail!("mpv_create returned null");
        }
        let mpv = Self { api, handle };
        for (k, v) in options {
            let (k, v) = (CString::new(*k)?, CString::new(*v)?);
            // SAFETY: valid handle and NUL-terminated strings.
            let code = unsafe { (mpv.api.set_option_string)(mpv.handle, k.as_ptr(), v.as_ptr()) };
            mpv.api.check(code, &format!("option {k:?}={v:?}"))?;
        }
        // SAFETY: valid handle, called once.
        mpv.api.check(
            unsafe { (mpv.api.initialize)(mpv.handle) },
            "mpv_initialize",
        )?;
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
        self.api.check(code, &format!("command {args:?}"))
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

    /// Creates a software render context. Only one may exist per core.
    pub fn sw_renderer(self: &Arc<Self>) -> Result<SwRenderer> {
        let api_type = c"sw";
        let mut params = [
            RenderParam {
                kind: RENDER_PARAM_API_TYPE,
                data: api_type.as_ptr() as *mut c_void,
            },
            RenderParam {
                kind: RENDER_PARAM_INVALID,
                data: ptr::null_mut(),
            },
        ];
        let mut ctx: RenderCtx = ptr::null_mut();
        // SAFETY: params array is INVALID-terminated and lives across the call.
        let code = unsafe { (self.api.render_create)(&mut ctx, self.handle, params.as_mut_ptr()) };
        self.api.check(code, "mpv_render_context_create")?;
        Ok(SwRenderer {
            mpv: self.clone(),
            ctx,
        })
    }
}

impl Drop for Mpv {
    fn drop(&mut self) {
        // SAFETY: the handle is valid and not used after this.
        unsafe { (self.api.terminate_destroy)(self.handle) }
    }
}

/// Software render context: mpv scales and converts frames on the CPU into a
/// caller-owned BGRX buffer.
pub struct SwRenderer {
    mpv: Arc<Mpv>,
    ctx: RenderCtx,
}

// SAFETY: render functions may be called from any single thread at a time;
// SwRenderer is moved to (and used only by) the render thread.
unsafe impl Send for SwRenderer {}

impl SwRenderer {
    /// `callback` fires from an mpv thread when a new frame may be ready. It
    /// must not call into mpv; it should only wake the render thread.
    pub fn set_update_callback(&mut self, callback: Box<dyn Fn() + Send + Sync>) {
        unsafe extern "C" fn trampoline(data: *mut c_void) {
            // SAFETY: `data` is the leaked Box set below and lives as long as the context.
            let cb = unsafe { &*(data as *const Box<dyn Fn() + Send + Sync>) };
            cb();
        }
        let data = Box::into_raw(Box::new(callback)) as *mut c_void;
        // SAFETY: valid context; the leaked box outlives it (spike: never freed).
        unsafe { (self.mpv.api.render_set_update_callback)(self.ctx, Some(trampoline), data) }
    }

    pub fn update(&mut self) -> u64 {
        // SAFETY: valid context, called from the render thread.
        unsafe { (self.mpv.api.render_update)(self.ctx) }
    }

    /// Renders the current frame into `buf` (BGRX, `stride` bytes per row).
    /// Blocks until the frame's display time, which paces playback.
    pub fn render(&mut self, buf: &mut [u8], width: u32, height: u32, stride: usize) -> Result<()> {
        assert!(buf.len() >= stride * height as usize);
        let mut size = [width as c_int, height as c_int];
        let format = c"bgr0";
        let mut stride = stride;
        let mut params = [
            RenderParam {
                kind: RENDER_PARAM_SW_SIZE,
                data: size.as_mut_ptr().cast(),
            },
            RenderParam {
                kind: RENDER_PARAM_SW_FORMAT,
                data: format.as_ptr() as *mut c_void,
            },
            RenderParam {
                kind: RENDER_PARAM_SW_STRIDE,
                data: (&raw mut stride).cast(),
            },
            RenderParam {
                kind: RENDER_PARAM_SW_POINTER,
                data: buf.as_mut_ptr().cast(),
            },
            RenderParam {
                kind: RENDER_PARAM_INVALID,
                data: ptr::null_mut(),
            },
        ];
        // SAFETY: all pointers are valid for the duration of the call; buffer
        // size checked above.
        let code = unsafe { (self.mpv.api.render_render)(self.ctx, params.as_mut_ptr()) };
        self.mpv.api.check(code, "mpv_render_context_render")
    }
}

impl Drop for SwRenderer {
    fn drop(&mut self) {
        // SAFETY: context is valid and freed before the core (we hold an Arc).
        unsafe { (self.mpv.api.render_free)(self.ctx) }
    }
}
