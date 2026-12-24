//! SPIRV-Tools' validator from a shared library: what `spirv-val --target-env vulkan1.3` checks.

use crate::input::{Error, Result};
use std::ffi::{CStr, CString, c_char, c_int, c_void};
use std::sync::Mutex;

#[repr(C)]
struct Binary {
    code: *const u32,
    words: usize,
}

#[repr(C)]
struct Diagnostic {
    line: usize,
    column: usize,
    index: usize,
    error: *const c_char,
    is_text: bool,
}

type ParseEnv = unsafe extern "C" fn(*const c_char, *mut c_int) -> bool;
type ContextCreate = unsafe extern "C" fn(c_int) -> *mut c_void;
type OptionsCreate = unsafe extern "C" fn() -> *mut c_void;
type Validate = unsafe extern "C" fn(*mut c_void, *mut c_void, *const Binary, *mut *mut Diagnostic) -> c_int;
type DiagnosticDestroy = unsafe extern "C" fn(*mut Diagnostic);
type Version = unsafe extern "C" fn() -> *const c_char;

/// Checks one module: the first line of the error, or `None`.
pub trait Check: Sync {
    /// Names the validator, for the results' stamp.
    fn id(&self) -> String;
    fn check(&self, spirv: &[u8]) -> Option<String>;
}

/// No validator.
pub struct Unchecked;

impl Check for Unchecked {
    fn id(&self) -> String {
        "none".into()
    }
    fn check(&self, _: &[u8]) -> Option<String> {
        None
    }
}

pub struct SpirvTools {
    env: c_int,
    context_create: ContextCreate,
    options_create: OptionsCreate,
    validate: Validate,
    destroy: DiagnosticDestroy,
    version: String,
    /// (context, options) pairs not in use; a context serves one thread at a time.
    free: Mutex<Vec<(usize, usize)>>,
}

impl SpirvTools {
    pub fn open(library: &str) -> Result<SpirvTools> {
        let name = CString::new(library).map_err(|_| Error("a bad library path".into()))?;
        // SAFETY: a C string; the handle stays open for the life of the process.
        let handle = unsafe { libc::dlopen(name.as_ptr(), libc::RTLD_NOW) };
        if handle.is_null() {
            return Err(Error(format!("cannot load {library}")));
        }
        let symbol = |name: &CStr| {
            // SAFETY: the handle is open and the name is a C string.
            let p = unsafe { libc::dlsym(handle, name.as_ptr()) };
            if p.is_null() { Err(Error(format!("{library} has no {}", name.to_string_lossy()))) } else { Ok(p) }
        };
        // SAFETY: each symbol is transmuted to the type its declaration in libspirv.h has.
        unsafe {
            let parse: ParseEnv = std::mem::transmute(symbol(c"spvParseTargetEnv")?);
            let version: Version = std::mem::transmute(symbol(c"spvSoftwareVersionDetailsString")?);
            let mut env = 0;
            if !parse(c"vulkan1.3".as_ptr(), &mut env) {
                return Err(Error(format!("{library} has no vulkan1.3 target environment")));
            }
            Ok(SpirvTools {
                env,
                context_create: std::mem::transmute::<*mut c_void, ContextCreate>(symbol(c"spvContextCreate")?),
                options_create: std::mem::transmute::<*mut c_void, OptionsCreate>(symbol(c"spvValidatorOptionsCreate")?),
                validate: std::mem::transmute::<*mut c_void, Validate>(symbol(c"spvValidateWithOptions")?),
                destroy: std::mem::transmute::<*mut c_void, DiagnosticDestroy>(symbol(c"spvDiagnosticDestroy")?),
                version: CStr::from_ptr(version()).to_string_lossy().trim().to_string(),
                free: Mutex::new(Vec::new()),
            })
        }
    }
}

impl Check for SpirvTools {
    fn id(&self) -> String {
        self.version.clone()
    }

    fn check(&self, spirv: &[u8]) -> Option<String> {
        let words: Vec<u32> = spirv.chunks_exact(4).map(|w| u32::from_le_bytes([w[0], w[1], w[2], w[3]])).collect();
        let pooled = self.free.lock().unwrap_or_else(|e| e.into_inner()).pop();
        // SAFETY: the create functions take what `open` parsed.
        let (context, options) = pooled.unwrap_or_else(|| unsafe { ((self.context_create)(self.env) as usize, (self.options_create)() as usize) });
        let binary = Binary { code: words.as_ptr(), words: words.len() };
        let mut diagnostic: *mut Diagnostic = std::ptr::null_mut();
        // SAFETY: the context and options are this thread's until pushed back; `words` outlives the call.
        let r = unsafe { (self.validate)(context as *mut c_void, options as *mut c_void, &binary, &mut diagnostic) };
        let message = (r != 0).then(|| {
            // SAFETY: a diagnostic the call returned, valid until destroyed below.
            match unsafe { diagnostic.as_ref() } {
                Some(d) if !d.error.is_null() => {
                    // SAFETY: a C string of the diagnostic.
                    let text = unsafe { CStr::from_ptr(d.error) }.to_string_lossy().into_owned();
                    format!("error: line {}: {}", d.index, text.lines().next().unwrap_or(""))
                }
                _ => format!("spvValidateWithOptions returned {r}"),
            }
        });
        if !diagnostic.is_null() {
            // SAFETY: not used after this.
            unsafe { (self.destroy)(diagnostic) };
        }
        self.free.lock().unwrap_or_else(|e| e.into_inner()).push((context, options));
        message
    }
}
