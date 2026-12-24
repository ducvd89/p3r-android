//! What the app's native code needs of JNI, and no more. A [`Env`] is the calling thread's; objects are
//! the raw references JNI hands out. Strings cross as UTF-16, never as JNI's modified UTF-8, so every
//! character of a name arrives as it is.

use std::ffi::{CStr, c_char, c_void};
use std::marker::PhantomData;
use std::ops::Deref;
use std::ptr::{null, null_mut};

pub type Object = *mut c_void;
pub type Method = *mut c_void;

const VERSION_1_6: i32 = 0x0001_0006;

/// One argument of a call (`jvalue`).
#[repr(C)]
#[derive(Clone, Copy)]
pub union Value {
    boolean: u8,
    int: i32,
    long: i64,
    float: f32,
    object: Object,
}

impl Value {
    // every constructor fills all eight bytes, so no call reads a part that was never written
    pub fn boolean(v: bool) -> Value {
        Value::long(v as i64)
    }
    pub fn int(v: i32) -> Value {
        Value::long(v as u32 as i64)
    }
    pub fn long(long: i64) -> Value {
        Value { long }
    }
    pub fn float(v: f32) -> Value {
        Value::long(v.to_bits() as i64)
    }
    pub fn object(v: Object) -> Value {
        Value::long(v as usize as i64)
    }
}

/// A Java exception came out of a call; it has been described to the log and cleared.
#[derive(Debug, PartialEq, Eq)]
pub struct Thrown;

/// The places of the functions used, in `jni.h`'s two tables. `tests` checks them against the NDK's header.
macro_rules! slots {
    ($list:ident: $($name:ident $java:ident = $at:literal),* $(,)?) => {
        $(const $name: usize = $at;)*
        #[cfg(test)]
        const $list: &[(&str, usize)] = &[$((stringify!($java), $name)),*];
    };
}

slots! { ENV_SLOTS:
    FIND_CLASS FindClass = 6,
    EXCEPTION_OCCURRED ExceptionOccurred = 15,
    EXCEPTION_DESCRIBE ExceptionDescribe = 16,
    EXCEPTION_CLEAR ExceptionClear = 17,
    NEW_GLOBAL_REF NewGlobalRef = 21,
    DELETE_GLOBAL_REF DeleteGlobalRef = 22,
    DELETE_LOCAL_REF DeleteLocalRef = 23,
    GET_OBJECT_CLASS GetObjectClass = 31,
    IS_INSTANCE_OF IsInstanceOf = 32,
    GET_METHOD_ID GetMethodID = 33,
    CALL_OBJECT_METHOD_A CallObjectMethodA = 36,
    CALL_BOOLEAN_METHOD_A CallBooleanMethodA = 39,
    CALL_INT_METHOD_A CallIntMethodA = 51,
    CALL_LONG_METHOD_A CallLongMethodA = 54,
    CALL_VOID_METHOD_A CallVoidMethodA = 63,
    GET_STATIC_METHOD_ID GetStaticMethodID = 113,
    CALL_STATIC_OBJECT_METHOD_A CallStaticObjectMethodA = 116,
    CALL_STATIC_BOOLEAN_METHOD_A CallStaticBooleanMethodA = 119,
    CALL_STATIC_INT_METHOD_A CallStaticIntMethodA = 131,
    CALL_STATIC_VOID_METHOD_A CallStaticVoidMethodA = 143,
    NEW_STRING NewString = 163,
    GET_STRING_LENGTH GetStringLength = 164,
    GET_ARRAY_LENGTH GetArrayLength = 171,
    NEW_OBJECT_ARRAY NewObjectArray = 172,
    GET_OBJECT_ARRAY_ELEMENT GetObjectArrayElement = 173,
    SET_OBJECT_ARRAY_ELEMENT SetObjectArrayElement = 174,
    NEW_BYTE_ARRAY NewByteArray = 176,
    NEW_INT_ARRAY NewIntArray = 179,
    GET_BYTE_ARRAY_REGION GetByteArrayRegion = 200,
    GET_INT_ARRAY_REGION GetIntArrayRegion = 203,
    GET_FLOAT_ARRAY_REGION GetFloatArrayRegion = 205,
    SET_BYTE_ARRAY_REGION SetByteArrayRegion = 208,
    SET_INT_ARRAY_REGION SetIntArrayRegion = 211,
    SET_LONG_ARRAY_REGION SetLongArrayRegion = 212,
    SET_FLOAT_ARRAY_REGION SetFloatArrayRegion = 213,
    GET_JAVA_VM GetJavaVM = 219,
    GET_STRING_REGION GetStringRegion = 220,
    EXCEPTION_CHECK ExceptionCheck = 228,
    GET_DIRECT_BUFFER_ADDRESS GetDirectBufferAddress = 230,
    GET_DIRECT_BUFFER_CAPACITY GetDirectBufferCapacity = 231,
}

slots! { VM_SLOTS:
    ATTACH_CURRENT_THREAD AttachCurrentThread = 4,
    DETACH_CURRENT_THREAD DetachCurrentThread = 5,
}

type Table = *const *const c_void;

/// # Safety
/// `table` points to a JNI function table and `F` is the type of the function at `at`.
unsafe fn function<F: Copy>(table: *const Table, at: usize) -> F {
    const { assert!(size_of::<F>() == size_of::<*const c_void>()) };
    std::mem::transmute_copy(&*(*table).add(at))
}

/// `name(env, args...) -> result` through the table.
macro_rules! jni {
    ($env:expr, $at:expr, ($($arg:expr => $type:ty),*) -> $result:ty) => {{
        type F = unsafe extern "C" fn(*mut c_void, $($type),*) -> $result;
        // SAFETY: the slot holds the function of this signature; the arguments are live references of
        // this thread (Env::from_raw's contract).
        unsafe { function::<F>($env.raw, $at)($env.raw.cast_mut().cast(), $($arg),*) }
    }};
}

/// `JNIEnv *` of the calling thread.
#[derive(Clone, Copy)]
pub struct Env {
    raw: *const Table,
}

macro_rules! regions {
    ($get:ident, $set:ident, $type:ty, $get_at:ident, $set_at:ident) => {
        /// The array's first elements, at most `max`; empty for null.
        pub fn $get(self, array: Object, max: usize) -> Vec<$type> {
            let n = self.array_length(array).min(max);
            let mut out = vec![<$type>::default(); n];
            if n > 0 {
                jni!(self, $get_at, (array => Object, 0 => i32, n as i32 => i32, out.as_mut_ptr() => *mut $type) -> ());
            }
            out
        }

        /// Writes as much of `data` as the array holds.
        pub fn $set(self, array: Object, data: &[$type]) {
            let n = self.array_length(array).min(data.len());
            if n > 0 {
                jni!(self, $set_at, (array => Object, 0 => i32, n as i32 => i32, data.as_ptr() => *const $type) -> ());
            }
        }
    };
}

macro_rules! calls {
    ($name:ident, $raw:ty, $type:ty, $at:ident, $from:expr) => {
        /// A method of `object`. A thrown exception is described, cleared and handed back as a local reference.
        pub fn $name(self, object: Object, method: Method, args: &[Value]) -> Result<$type, Object> {
            let r = jni!(self, $at, (object => Object, method => Method, args.as_ptr() => *const Value) -> $raw);
            match self.take_thrown() {
                Some(thrown) => Err(thrown),
                None => Ok($from(r)),
            }
        }
    };
}

macro_rules! static_calls {
    ($name:ident, $type:ty, $at:ident) => {
        pub fn $name(self, class: Object, method: Method, args: &[Value]) -> Result<$type, Thrown> {
            let r = jni!(self, $at, (class => Object, method => Method, args.as_ptr() => *const Value) -> $type);
            self.checked(r)
        }
    };
}

impl Env {
    /// # Safety
    /// `env` is the calling thread's `JNIEnv *`. Every object later given to its methods is a live
    /// reference of this thread (or a global one) of the kind the method names, and every method ID
    /// belongs to the class or object and the argument list it is called with.
    pub unsafe fn from_raw(env: *mut c_void) -> Env {
        Env { raw: env.cast_const().cast() }
    }

    fn checked<T>(self, result: T) -> Result<T, Thrown> {
        if self.take_exception() { Err(Thrown) } else { Ok(result) }
    }

    /// Whether an exception was pending; it is described and cleared.
    pub fn take_exception(self) -> bool {
        let pending = jni!(self, EXCEPTION_CHECK, () -> u8) != 0;
        if pending {
            jni!(self, EXCEPTION_DESCRIBE, () -> ());
            jni!(self, EXCEPTION_CLEAR, () -> ());
        }
        pending
    }

    // ---- classes, methods, references ----

    pub fn find_class(self, name: &CStr) -> Option<Object> {
        let class = jni!(self, FIND_CLASS, (name.as_ptr() => *const c_char) -> Object);
        self.found(class)
    }

    pub fn object_class(self, object: Object) -> Object {
        jni!(self, GET_OBJECT_CLASS, (object => Object) -> Object)
    }

    pub fn static_method(self, class: Object, name: &CStr, signature: &CStr) -> Option<Method> {
        let m = jni!(self, GET_STATIC_METHOD_ID, (class => Object, name.as_ptr() => *const c_char, signature.as_ptr() => *const c_char) -> Method);
        self.found(m)
    }

    pub fn method(self, class: Object, name: &CStr, signature: &CStr) -> Option<Method> {
        let m = jni!(self, GET_METHOD_ID, (class => Object, name.as_ptr() => *const c_char, signature.as_ptr() => *const c_char) -> Method);
        self.found(m)
    }

    /// A lookup that fails leaves an exception pending.
    fn found(self, p: *mut c_void) -> Option<*mut c_void> {
        if self.take_exception() || p.is_null() { None } else { Some(p) }
    }

    pub fn new_global(self, object: Object) -> Object {
        jni!(self, NEW_GLOBAL_REF, (object => Object) -> Object)
    }

    pub fn delete_global(self, object: Object) {
        jni!(self, DELETE_GLOBAL_REF, (object => Object) -> ());
    }

    pub fn delete_local(self, object: Object) {
        jni!(self, DELETE_LOCAL_REF, (object => Object) -> ());
    }

    // ---- calls ----

    static_calls!(call_static_object, Object, CALL_STATIC_OBJECT_METHOD_A);
    static_calls!(call_static_int, i32, CALL_STATIC_INT_METHOD_A);
    static_calls!(call_static_void, (), CALL_STATIC_VOID_METHOD_A);

    pub fn call_static_boolean(self, class: Object, method: Method, args: &[Value]) -> Result<bool, Thrown> {
        let r = jni!(self, CALL_STATIC_BOOLEAN_METHOD_A, (class => Object, method => Method, args.as_ptr() => *const Value) -> u8);
        self.checked(r != 0)
    }

    pub fn call_void(self, object: Object, method: Method, args: &[Value]) -> Result<(), Thrown> {
        jni!(self, CALL_VOID_METHOD_A, (object => Object, method => Method, args.as_ptr() => *const Value) -> ());
        self.checked(())
    }

    calls!(call_object, Object, Object, CALL_OBJECT_METHOD_A, |r| r);
    calls!(call_int, i32, i32, CALL_INT_METHOD_A, |r| r);
    calls!(call_long, i64, i64, CALL_LONG_METHOD_A, |r| r);
    calls!(call_boolean, u8, bool, CALL_BOOLEAN_METHOD_A, |r| r != 0);

    pub fn is_instance(self, object: Object, class: Object) -> bool {
        jni!(self, IS_INSTANCE_OF, (object => Object, class => Object) -> u8) != 0
    }

    /// The pending exception, described to the log and cleared.
    pub fn take_thrown(self) -> Option<Object> {
        let thrown = jni!(self, EXCEPTION_OCCURRED, () -> Object);
        if thrown.is_null() {
            return None;
        }
        self.take_exception();
        Some(thrown)
    }

    // ---- strings ----

    /// A new `String`; null when Java has no memory for it.
    pub fn new_string(self, text: &str) -> Object {
        let units: Vec<u16> = text.encode_utf16().collect();
        let s = jni!(self, NEW_STRING, (units.as_ptr() => *const u16, units.len() as i32 => i32) -> Object);
        self.take_exception();
        s
    }

    /// A `String`'s text; None for null. A lone surrogate becomes U+FFFD.
    pub fn string(self, string: Object) -> Option<String> {
        if string.is_null() {
            return None;
        }
        let n = jni!(self, GET_STRING_LENGTH, (string => Object) -> i32).max(0);
        let mut units = vec![0u16; n as usize];
        if n > 0 {
            jni!(self, GET_STRING_REGION, (string => Object, 0 => i32, n => i32, units.as_mut_ptr() => *mut u16) -> ());
        }
        Some(String::from_utf16_lossy(&units))
    }

    // ---- arrays ----

    /// 0 for null.
    pub fn array_length(self, array: Object) -> usize {
        if array.is_null() {
            return 0;
        }
        jni!(self, GET_ARRAY_LENGTH, (array => Object) -> i32).max(0) as usize
    }

    /// An `Object[]`'s element as a new local reference.
    pub fn element(self, array: Object, index: usize) -> Object {
        jni!(self, GET_OBJECT_ARRAY_ELEMENT, (array => Object, index as i32 => i32) -> Object)
    }

    /// A new `String[]` holding `items`; null when Java has no memory for it.
    pub fn new_strings(self, items: &[String]) -> Object {
        let Some(class) = self.find_class(c"java/lang/String") else { return null_mut() };
        let array = jni!(self, NEW_OBJECT_ARRAY, (items.len() as i32 => i32, class => Object, null_mut() => Object) -> Object);
        self.delete_local(class);
        if self.take_exception() || array.is_null() {
            return null_mut();
        }
        for (i, item) in items.iter().enumerate() {
            let s = self.new_string(item);
            jni!(self, SET_OBJECT_ARRAY_ELEMENT, (array => Object, i as i32 => i32, s => Object) -> ());
            if !s.is_null() {
                self.delete_local(s);
            }
        }
        array
    }

    /// A `String[]`'s items; a null item is empty.
    pub fn strings(self, array: Object) -> Vec<String> {
        (0..self.array_length(array))
            .map(|i| {
                let item = self.element(array, i);
                let text = self.string(item).unwrap_or_default();
                // a long list must not fill the frame's table of local references
                if !item.is_null() {
                    self.delete_local(item);
                }
                text
            })
            .collect()
    }

    /// A new `byte[]` holding `data`; null when Java has no memory for it.
    pub fn new_bytes(self, data: &[u8]) -> Object {
        let array = jni!(self, NEW_BYTE_ARRAY, (data.len() as i32 => i32) -> Object);
        if self.take_exception() || array.is_null() {
            return null_mut();
        }
        if !data.is_empty() {
            jni!(self, SET_BYTE_ARRAY_REGION, (array => Object, 0 => i32, data.len() as i32 => i32, data.as_ptr() => *const u8) -> ());
        }
        array
    }

    /// The `byte[]`'s first bytes, at most `max`; empty for null.
    pub fn bytes(self, array: Object, max: usize) -> Vec<u8> {
        let n = self.array_length(array).min(max);
        let mut out = vec![0u8; n];
        if n > 0 {
            jni!(self, GET_BYTE_ARRAY_REGION, (array => Object, 0 => i32, n as i32 => i32, out.as_mut_ptr() => *mut u8) -> ());
        }
        out
    }

    /// A new `int[]` holding `data`; null when Java has no memory for it.
    pub fn new_ints(self, data: &[i32]) -> Object {
        let array = jni!(self, NEW_INT_ARRAY, (data.len() as i32 => i32) -> Object);
        if self.take_exception() || array.is_null() {
            return null_mut();
        }
        self.set_ints(array, data);
        array
    }

    regions!(ints, set_ints, i32, GET_INT_ARRAY_REGION, SET_INT_ARRAY_REGION);
    regions!(floats, set_floats, f32, GET_FLOAT_ARRAY_REGION, SET_FLOAT_ARRAY_REGION);

    pub fn set_longs(self, array: Object, data: &[i64]) {
        let n = self.array_length(array).min(data.len());
        if n > 0 {
            jni!(self, SET_LONG_ARRAY_REGION, (array => Object, 0 => i32, n as i32 => i32, data.as_ptr() => *const i64) -> ());
        }
    }

    /// A direct buffer's memory and size; None for null or a buffer that is not direct.
    pub fn direct_buffer(self, buffer: Object) -> Option<(*mut u8, usize)> {
        if buffer.is_null() {
            return None;
        }
        let p = jni!(self, GET_DIRECT_BUFFER_ADDRESS, (buffer => Object) -> *mut u8);
        let n = jni!(self, GET_DIRECT_BUFFER_CAPACITY, (buffer => Object) -> i64);
        (!p.is_null() && n >= 0).then_some((p, n as usize))
    }

    // ---- threads ----

    pub fn vm(self) -> Option<Vm> {
        let mut vm: *const Table = null();
        let rc = jni!(self, GET_JAVA_VM, (&mut vm => *mut *const Table) -> i32);
        (rc == 0 && !vm.is_null()).then_some(Vm { raw: vm })
    }
}

/// The process's `JavaVM *`.
#[derive(Clone, Copy)]
pub struct Vm {
    raw: *const Table,
}

// SAFETY: a JavaVM is one for the process and its functions may be called from any thread.
unsafe impl Send for Vm {}
// SAFETY: as above.
unsafe impl Sync for Vm {}

#[repr(C)]
struct AttachArgs {
    version: i32,
    name: *const c_char,
    group: Object,
}

impl Vm {
    /// Attaches the calling thread, which must not be attached yet, until the guard drops.
    pub fn attach(self, name: &CStr) -> Option<Attached> {
        type Attach = unsafe extern "C" fn(*const Table, *mut *mut c_void, *const AttachArgs) -> i32;
        let args = AttachArgs {
            version: VERSION_1_6,
            name: name.as_ptr(),
            group: null_mut(),
        };
        let mut env = null_mut();
        // SAFETY: the slot holds AttachCurrentThread; the arguments live through the call.
        let rc = unsafe { function::<Attach>(self.raw, ATTACH_CURRENT_THREAD)(self.raw, &mut env, &args) };
        if rc != 0 || env.is_null() {
            return None;
        }
        // SAFETY: the env just made for this thread.
        let env = unsafe { Env::from_raw(env) };
        Some(Attached {
            env,
            vm: self,
            not_send: PhantomData,
        })
    }
}

/// An attached thread. Dropping it detaches, which also frees the thread's local references.
pub struct Attached {
    env: Env,
    vm: Vm,
    not_send: PhantomData<*const ()>,
}

impl Deref for Attached {
    type Target = Env;
    fn deref(&self) -> &Env {
        &self.env
    }
}

impl Drop for Attached {
    fn drop(&mut self) {
        type Detach = unsafe extern "C" fn(*const Table) -> i32;
        // SAFETY: the slot holds DetachCurrentThread; this thread attached.
        unsafe { function::<Detach>(self.vm.raw, DETACH_CURRENT_THREAD)(self.vm.raw) };
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::PathBuf;

    fn header() -> Option<String> {
        let ndk = std::env::var_os("NDK").map(PathBuf::from).or_else(|| {
            let sdk = std::env::var_os("ANDROID_HOME")
                .map(PathBuf::from)
                .or_else(|| Some(PathBuf::from(std::env::var_os("HOME")?).join("Library/Android/sdk")))?;
            std::fs::read_dir(sdk.join("ndk")).ok()?.flatten().map(|e| e.path()).max()
        })?;
        let host = std::fs::read_dir(ndk.join("toolchains/llvm/prebuilt")).ok()?.flatten().next()?.path();
        std::fs::read_to_string(host.join("sysroot/usr/include/jni.h")).ok()
    }

    /// The member names of a struct of the header, in order.
    fn members(header: &str, name: &str) -> Vec<String> {
        let start = header.find(&format!("struct {name} {{")).expect("the struct");
        let body = &header[start..];
        let body = &body[body.find('{').unwrap() + 1..body.find("\n};").unwrap()];
        let code: String = body.lines().map(|l| l.split("//").next().unwrap_or("")).collect::<Vec<_>>().join("\n");
        let mut code = code.as_str();
        let mut plain = String::new();
        while let Some((before, rest)) = code.split_once("/*") {
            plain.push_str(before);
            code = rest.split_once("*/").map_or("", |r| r.1);
        }
        plain.push_str(code);
        plain
            .split(';')
            .map(str::trim)
            .filter(|d| !d.is_empty())
            .map(|d| match d.split_once("(*") {
                Some((_, rest)) => rest.split(')').next().unwrap().trim().to_string(),
                None => d.split_whitespace().last().unwrap().to_string(),
            })
            .collect()
    }

    #[test]
    fn slots_match_the_ndk_header() {
        let Some(header) = header() else {
            eprintln!("no NDK here: the JNI slots are not checked");
            return;
        };
        for (table, slots) in [("JNINativeInterface", ENV_SLOTS), ("JNIInvokeInterface", VM_SLOTS)] {
            let names = members(&header, table);
            for (name, at) in slots {
                assert_eq!(names.get(*at).map(String::as_str), Some(*name), "{table} slot {at}");
            }
        }
        assert_eq!(members(&header, "JNINativeInterface").len(), 233);
    }
}
