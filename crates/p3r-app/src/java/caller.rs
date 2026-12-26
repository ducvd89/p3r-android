//! Calls from the library into an object of the app's: one that answers false or null says why.

use super::text;
use p3r_jni::{Env, Method, Object, Value};
use std::ffi::CStr;

type Result<T> = std::result::Result<T, String>;

/// An object of the app's that the library calls back: valid for one call, on its thread.
pub struct Caller {
    pub env: Env,
    object: Object,
    class: Object,
}

impl Caller {
    /// `object` is not null.
    pub fn new(env: Env, object: Object) -> Caller {
        Caller { env, object, class: env.object_class(object) }
    }

    pub fn method(&self, name: &CStr, signature: &CStr) -> Result<Method> {
        self.env.method(self.class, name, signature).ok_or("A part of the app is missing".into())
    }

    pub fn release(&self, all: &[Object]) {
        all.iter().filter(|o| !o.is_null()).for_each(|o| self.env.delete_local(*o));
    }

    /// What the last call failed of, meant for the player.
    fn why(&self) -> String {
        let said = self.method(c"why", c"()Ljava/lang/String;").ok().and_then(|m| self.env.call_object(self.object, m, &[]).ok()).filter(|s| !s.is_null());
        let out = said.map(|s| text(self.env, s)).unwrap_or("The app did not answer".into());
        self.release(&[said.unwrap_or(std::ptr::null_mut())]);
        out
    }

    pub fn done(&self, name: &CStr, signature: &CStr, args: &[Value]) -> Result<()> {
        match self.env.call_boolean(self.object, self.method(name, signature)?, args) {
            Ok(true) => Ok(()),
            _ => Err(self.why()),
        }
    }

    pub fn flag(&self, name: &CStr) -> Result<bool> {
        self.env.call_boolean(self.object, self.method(name, c"()Z")?, &[]).map_err(|_| self.why())
    }

    pub fn data(&self, name: &CStr, signature: &CStr, args: &[Value]) -> Result<Vec<u8>> {
        let got = self.env.call_object(self.object, self.method(name, signature)?, args).ok().filter(|g| !g.is_null()).ok_or_else(|| self.why())?;
        let out = self.env.bytes(got, self.env.array_length(got));
        self.release(&[got]);
        Ok(out)
    }

    pub fn tell(&self, name: &CStr, signature: &CStr, args: &[Value]) {
        if let Ok(m) = self.method(name, signature) {
            let _ = self.env.call_void(self.object, m, args);
        }
    }
}
