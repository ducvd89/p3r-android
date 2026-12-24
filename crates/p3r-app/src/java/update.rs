//! Updates: the download reaches the connection through `dev.p3r.Net`.

use super::text;
use crate::update::download::{self, Answer, Device, Web};
use crate::update::problem::{Problem, Why};
use crate::update::{calls, releases};
use p3r_jni::{Env, Method, Object, Value};
use std::ffi::CStr;
use std::path::Path;
use std::ptr::null_mut;
use std::time::{SystemTime, UNIX_EPOCH};

const BLOCK: usize = 1 << 16;

/// The `Net` of one download: valid for the call, on its thread.
#[derive(Clone, Copy)]
struct Net {
    env: Env,
    net: Object,
    trouble: Object,
    open: Method,
    code: Method,
    header: Method,
    read: Method,
    free: Method,
    network: Method,
    stopped: Method,
    progress: Method,
    sleep: Method,
}

impl Net {
    fn of(env: Env, net: Object) -> Option<Net> {
        if net.is_null() {
            return None;
        }
        let class = env.object_class(net);
        let find = |name: &CStr, signature: &CStr| env.method(class, name, signature);
        Some(Net {
            env,
            net,
            trouble: env.find_class(c"dev/p3r/Net$Trouble")?,
            open: find(c"open", c"(Ljava/lang/String;JLjava/lang/String;)J")?,
            code: find(c"code", c"()I")?,
            header: find(c"header", c"(Ljava/lang/String;)Ljava/lang/String;")?,
            read: find(c"read", c"([B)I")?,
            free: find(c"free", c"()J")?,
            network: find(c"network", c"()Ljava/lang/String;")?,
            stopped: find(c"stopped", c"()Z")?,
            progress: find(c"progress", c"(JJ)V")?,
            sleep: find(c"sleep", c"(J)V")?,
        })
    }

    fn release(self, object: Object) {
        if !object.is_null() {
            self.env.delete_local(object);
        }
    }

    /// What a thrown exception means: a `Net.Trouble` says which, anything else is a slow connection.
    fn problem(self, thrown: Object) -> Problem {
        let env = self.env;
        let mut why = String::new();
        if env.is_instance(thrown, self.trouble)
            && let Some(message) = env.method(env.object_class(thrown), c"getMessage", c"()Ljava/lang/String;")
            && let Ok(said) = env.call_object(thrown, message, &[])
        {
            why = text(env, said);
            self.release(said);
        }
        self.release(thrown);
        let kind = match why.as_str() {
            "Offline" => Why::Offline,
            "Secure" => Why::Secure,
            "Metered" => Why::Metered,
            _ => Why::Slow,
        };
        Problem::new(kind, why)
    }
}

/// The answer of the request made last.
struct Reply {
    net: Net,
    block: Object,
}

impl Answer for Reply {
    fn code(&self) -> i32 {
        self.net.env.call_int(self.net.net, self.net.code, &[]).unwrap_or(-1)
    }

    fn header(&self, name: &str) -> Option<String> {
        let env = self.net.env;
        let name = env.new_string(name);
        let said = env.call_object(self.net.net, self.net.header, &[Value::object(name)]);
        self.net.release(name);
        let said = said.map_err(|thrown| self.net.release(thrown)).ok()?;
        let value = env.string(said);
        self.net.release(said);
        value
    }

    fn read(&mut self, into: &mut [u8]) -> Result<usize, Problem> {
        let env = self.net.env;
        if self.block.is_null() {
            self.block = env.new_bytes(&[0; BLOCK]);
        }
        let n = env.call_int(self.net.net, self.net.read, &[Value::object(self.block)]).map_err(|t| self.net.problem(t))?;
        let n = usize::try_from(n).unwrap_or(0).min(into.len()).min(BLOCK);
        into[..n].copy_from_slice(&env.bytes(self.block, n));
        Ok(n)
    }
}

impl Drop for Reply {
    fn drop(&mut self) {
        self.net.release(self.block);
    }
}

impl Web for Net {
    fn get(&mut self, url: &str, from: u64, etag: Option<&str>) -> Result<Box<dyn Answer>, Problem> {
        let env = self.env;
        let (url, etag) = (env.new_string(url), etag.map_or(null_mut(), |e| env.new_string(e)));
        let made = env.call_long(self.net, self.open, &[Value::object(url), Value::long(from as i64), Value::object(etag)]);
        self.release(url);
        self.release(etag);
        made.map_err(|t| self.problem(t))?;
        Ok(Box::new(Reply { net: *self, block: null_mut() }))
    }
}

impl Device for Net {
    fn free(&self) -> u64 {
        self.env.call_long(self.net, self.free, &[]).map_or(0, |n| u64::try_from(n).unwrap_or(0))
    }

    fn network(&self) -> Result<(), Problem> {
        let said = self.env.call_object(self.net, self.network, &[]).map_err(|t| self.problem(t))?;
        self.release(said);
        Ok(())
    }

    fn sleep(&self, ms: u64) {
        let _ = self.env.call_void(self.net, self.sleep, &[Value::long(ms as i64)]);
    }

    fn now_seconds(&self) -> i64 {
        SystemTime::now().duration_since(UNIX_EPOCH).map_or(0, |d| d.as_secs() as i64)
    }

    fn stopped(&self) -> bool {
        // a Net that throws here is not asked to go on
        self.env.call_boolean(self.net, self.stopped, &[]).unwrap_or(true)
    }

    fn progress(&mut self, done: u64, total: u64) {
        let _ = self.env.call_void(self.net, self.progress, &[Value::long(done as i64), Value::long(total as i64)]);
    }
}

core!(Java_dev_p3r_Core_updateFind(env, json: Object, version: Object) -> Object { env.new_string(&calls::find(&text(env, json), &text(env, version))) });
core!(Java_dev_p3r_Core_updateRun(env, dir: Object, offer: Object, net: Object) -> Object {
    let (dir, offer) = (text(env, dir), text(env, offer));
    let done = calls::run(&offer, |want| {
        let mut web = Net::of(env, net).ok_or_else(|| Problem::new(Why::Installer, "no connection object"))?;
        let mut device = web;
        download::run(Path::new(&dir), want, &mut web, &mut device)
    });
    env.new_string(&done)
});
core!(Java_dev_p3r_Core_updateVerify(env, dir: Object, offer: Object) -> Object { env.new_string(&calls::verify(&text(env, dir), &text(env, offer))) });
core!(Java_dev_p3r_Core_updateListUrl(env, repo: Object, token: Object) -> Object { env.new_string(&releases::list_url(&text(env, repo), &text(env, token))) });
